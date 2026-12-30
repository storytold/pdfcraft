//! Document tear-off, using the framework's tab gesture and native document windows.
//!
//! All windows use one engine, file watch and autosave timer. A window borrows those services
//! for its pass; moving a tab never serializes or reopens the PDF, including unsaved documents.

use crate::PdfCraftApp;

pub(crate) const MAX_DOCUMENT_WINDOWS: usize = 16;

/// Ask the host to quit every document window through its save guard.
#[cfg(not(target_arch = "wasm32"))]
fn request_application_quit(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("pdfcraft-application-quit"), true));
    ctx.request_repaint();
}

/// Queue a host-wide quit, returning false if it needs a user decision.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn request_managed_quit(ctx: &egui::Context, local_work_at_risk: bool) -> bool {
    let needs_confirmation = ctx.data(|data| data.get_temp::<bool>(egui::Id::unique("pdfcraft-quit-needs-confirmation"))).unwrap_or(false);
    request_application_quit(ctx);
    !(needs_confirmation || local_work_at_risk)
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub(crate) struct PendingWindowPaths {
    paths: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    next: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingWindowPaths {
    pub(crate) fn reserve(&self, path: &str) -> bool {
        let mut paths = self.paths.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if paths.iter().any(|pending| crate::app::same_file(pending, path)) {
            return false;
        }
        paths.push(path.to_owned());
        true
    }

    pub(crate) fn contains(&self, path: &str) -> bool {
        self.paths.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().any(|pending| crate::app::same_file(pending, path))
    }

    pub(crate) fn next_request(&self) -> u64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    fn replace(&self, paths: Vec<String>) {
        *self.paths.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = paths;
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum WindowOpenTarget {
    Document(pdfcraft_engine::DocId),
    Attachment { doc: pdfcraft_engine::DocId, identity: pdfcraft_engine::AttachmentIdentity, initial: bool },
    Pending { path: String, remote: bool },
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct WindowOpenRequest {
    pub order: u64,
    pub target: WindowOpenTarget,
    pub destination: Option<pdfcraft_render::RemoteDestination>,
    pub commands: Vec<crate::state::OpenCommand>,
    pub scope: Option<crate::agent_scope::Guard>,
    pub group: Option<crate::last_session::OpenGroup>,
    pub display: Option<crate::state::LaunchView>,
    pub activate: bool,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
pub(crate) enum DocumentWindowsBlock {
    Wayland,
    Fullscreen,
    NoNativeViewport,
}

impl PdfCraftApp {
    pub(crate) fn document_windows_refusal(&self) -> Option<&'static str> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.document_windows_block? {
                DocumentWindowsBlock::Wayland => Some(tl!("Moving tabs to new windows is not available on Wayland")),
                DocumentWindowsBlock::Fullscreen => Some(tl!("Exit full screen before moving a tab to a new window")),
                DocumentWindowsBlock::NoNativeViewport => Some(tl!("This window cannot open another native document window")),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn has_unfinished_opens(&self) -> bool {
        !self.pending_opens.is_empty() || !self.window_open_requests.is_empty() || !self.open_commands.is_empty() || self.password_prompt.is_some()
    }

    /// Whether this view can move without leaving a dialog or background edit behind.
    pub fn can_detach_tab(&self, key: u64) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if !self.pending_opens.is_empty()
            || !self.window_open_requests.is_empty()
            || !matches!(self.updater.status(), craft::update::updater::Status::Idle)
        {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .tab_with_key(key)
            .and_then(|i| self.views.get(i))
            .is_some_and(|view| self.pending_destinations.iter().any(|pending| pending.doc == view.id))
        {
            return false;
        }
        self.managed_windows
            && self.document_windows_refusal().is_none()
            && self.document_window_count < MAX_DOCUMENT_WINDOWS
            && !self.window_close_requested
            && !self.window_close_ready
            && self.detach_request.is_none()
            && self.open_commands.is_empty()
            && !self.modal_open()
            && !self.picks_pending()
            && self.pending_save.is_none()
            && self.compare.is_none()
            && self.ocr_run.is_none()
            && self.ocr_batch.is_none()
            && !self.ocr_verify.open
            && self.action_run.is_none()
            && self.optimize_run.is_none()
            && self.scan_clean_run.is_none()
            && !self.has_pending_exports()
            && self.image_import.is_none()
            && self.tab_with_key(key).and_then(|i| self.views.get(i)).is_some_and(|view| {
                // A finished result is still owned by this window until its next drain.
                !self.ocr_verify.holds_reading_of(view.id) && !self.text_copies.contains(&view.id) && self.text_copies.counts().finished == 0
            })
    }

    /// Queue a move by view identity; the native host applies it after the window's pass.
    pub fn request_detach_tab(&mut self, key: u64, position: Option<egui::Pos2>) -> bool {
        if !self.can_detach_tab(key) {
            return false;
        }
        self.detach_request = Some((key, position.filter(|p| p.is_finite())));
        true
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::PdfCraftApp;
    use craft::ui::contract::{Props as _, ShowContainer as _};
    use craft::ui::runtime::windows::WindowHost;
    use craft::ui::shell::DocumentWindow;
    use egui::{Rect, Vec2, ViewportId};

    /// The desktop host. Closing the original window leaves detached windows running.
    pub struct NativeWindows {
        root: PdfCraftApp,
        windows: Vec<Window>,
        next: u64,
        root_hidden: bool,
        hidden_close_paint_pending: bool,
        restored_document: Option<fn(&str) -> bool>,
        require_native: bool,
        restoring_fullscreen: bool,
        command_window: Option<u64>,
        /// The last observed OS focus transition, independent of queued frame commands.
        focus_window: Option<u64>,
        focus_event_seen: bool,
        closing_settings: Option<crate::settings::PdfCraftSettings>,
        quitting: bool,
        quit_window: Option<u64>,
    }

    struct Window {
        key: u64,
        app: PdfCraftApp,
        initial_rect: Option<Rect>,
        initial_origin_px: Option<egui::Pos2>,
        focus_requested: bool,
        viewport: Option<ViewportId>,
        #[cfg(target_os = "linux")]
        clipboard_ready: bool,
    }

    /// Convert a physical desktop origin to the receiving viewport's points,
    /// not to the source viewport's points.
    fn window_origin_points(origin_px: egui::Pos2, native_scale: f32, zoom: f32) -> Option<egui::Pos2> {
        let scale = native_scale * zoom;
        (scale.is_finite() && scale > 0.0).then(|| origin_px / scale)
    }

    /// Keep a detached window inside the destination monitor's usable desktop area.
    fn clamp_window_origin(origin: egui::Pos2, size: Vec2, monitor: &craft::behavior::Monitor, zoom: f32) -> egui::Pos2 {
        let (position, bounds) = monitor.work_px.unwrap_or((monitor.pos_px, monitor.size_px));
        let min = egui::pos2(position[0] as f32, position[1] as f32);
        let max = (min + egui::vec2(bounds[0] as f32, bounds[1] as f32) - size * (monitor.scale * zoom)).max(min);
        egui::pos2(origin.x.clamp(min.x, max.x), origin.y.clamp(min.y, max.y))
    }

    /// Only the active pass holds the engine and its monitoring services. Restore them even
    /// when a window panics, so the root's crash guard and other windows still own all work.
    fn with_shared(root: &mut PdfCraftApp, child: &mut PdfCraftApp, run: impl FnOnce(&mut PdfCraftApp)) -> bool {
        fn swap(root: &mut PdfCraftApp, child: &mut PdfCraftApp) {
            std::mem::swap(&mut root.session, &mut child.session);
            std::mem::swap(&mut root.agent_input, &mut child.agent_input);
            std::mem::swap(&mut root.retired_agent_command_guard, &mut child.retired_agent_command_guard);
            std::mem::swap(&mut root.watch, &mut child.watch);
            std::mem::swap(&mut root.watch_changes, &mut child.watch_changes);
            std::mem::swap(&mut root.autosave, &mut child.autosave);
            std::mem::swap(&mut root.last_views, &mut child.last_views);
            std::mem::swap(&mut root.export_folders, &mut child.export_folders);
            std::mem::swap(&mut root.page_clipboard, &mut child.page_clipboard);
            std::mem::swap(&mut root.comment_clipboard, &mut child.comment_clipboard);
            std::mem::swap(&mut root.bookmark_clipboard, &mut child.bookmark_clipboard);
            std::mem::swap(&mut root.object_clipboard, &mut child.object_clipboard);
            std::mem::swap(&mut root.object_clip_mark, &mut child.object_clip_mark);
        }
        swap(root, child);
        let result = pdfcraft_engine::guard(|| run(child));
        swap(root, child);
        if let Err(error) = result {
            root.notify_error(error);
            return false;
        }
        true
    }

    impl NativeWindows {
        /// Opt in only from a desktop host that renders and retains every detached window.
        pub fn new(mut root: PdfCraftApp) -> Self {
            root.managed_windows = true;
            let host = Self {
                root,
                windows: Vec::new(),
                next: 0,
                root_hidden: false,
                hidden_close_paint_pending: false,
                restored_document: None,
                require_native: false,
                restoring_fullscreen: false,
                command_window: None,
                focus_window: None,
                focus_event_seen: false,
                closing_settings: None,
                quitting: false,
                quit_window: None,
            };
            host.sync_pending_paths();
            host
        }

        /// Require actual OS viewports instead of the framework's embedded fallback.
        /// The Linux desktop host opts in; modeled hosts may still render embedded windows.
        pub fn require_linux_windows(self, ctx: &egui::Context) -> Self {
            let mut host = self.require_native_windows();
            host.native_windows_ready(ctx);
            host
        }

        /// The original window, for a host that configures or drives it after construction.
        pub fn root_mut(&mut self) -> &mut PdfCraftApp {
            &mut self.root
        }

        /// The desktop must not turn a detached document into a layer in the root.
        pub fn require_native_windows(mut self) -> Self {
            self.require_native = true;
            self
        }

        /// When the parent is minimized, a restored immediate viewport can still
        /// report the previous frame's minimized state until it is drawn again.
        pub fn with_restore_check(mut self, check: fn(&str) -> bool) -> Self {
            self.restored_document = Some(check);
            self
        }

        fn update_native_window_availability(&mut self, host: &WindowHost, fullscreen: bool) -> bool {
            use super::DocumentWindowsBlock;
            use craft::host::target::Backend;

            let available = !fullscreen && host.opens_windows();
            let block = if host.shell().backend == Backend::Wayland {
                // A compositor may suspend the root callbacks that drive immediate viewports.
                Some(DocumentWindowsBlock::Wayland)
            } else if fullscreen {
                Some(DocumentWindowsBlock::Fullscreen)
            } else if !available {
                Some(DocumentWindowsBlock::NoNativeViewport)
            } else {
                None
            };
            self.root.document_windows_block = block;
            for window in &mut self.windows {
                window.app.document_windows_block = block;
            }
            available
        }

        fn native_windows_ready(&mut self, ctx: &egui::Context) -> bool {
            if !self.require_native {
                return true;
            }
            let host = WindowHost::of(ctx);
            let fullscreen = self.root.screen_mode.is_full_screen()
                || ctx.input(|input| input.raw.viewports.get(&ViewportId::ROOT).is_some_and(|info| info.fullscreen == Some(true)))
                || host.shell().window.state == craft::host::target::WindowState::Fullscreen;
            let available = self.update_native_window_availability(&host, fullscreen);
            if available {
                self.restoring_fullscreen = false;
            } else if (fullscreen || !host.positions_reported()) && !self.windows.is_empty() && !self.restoring_fullscreen {
                self.restoring_fullscreen = true;
                self.root.set_screen_mode(craft::ui::shell::ScreenMode::Standard);
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Fullscreen(false));
                #[cfg(target_os = "linux")]
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Maximized(false));
                self.root.notify_tr("The main window was restored to keep the other document windows separate");
            }
            available
        }

        fn keep_unmounted_window_positions(&mut self, ctx: &egui::Context) {
            let zoom = ctx.zoom_factor();
            for window in &mut self.windows {
                let Some(viewport) = window.viewport.take() else { continue };
                ctx.input(|input| {
                    let Some(info) = input.raw.viewports.get(&viewport) else { return };
                    // A minimized HWND can report its off-screen parking rectangle.
                    if info.minimized == Some(true) {
                        return;
                    }
                    let (Some(outer), Some(inner), Some(scale)) = (info.outer_rect, info.inner_rect, info.native_pixels_per_point) else { return };
                    if window.initial_origin_px.is_none() {
                        window.initial_rect = Some(Rect::from_min_size(outer.min, inner.size()));
                        window.initial_origin_px = Some(outer.min * (scale * zoom));
                    }
                });
            }
        }

        fn collect(&mut self, ctx: &egui::Context) {
            let _ = self.native_windows_ready(ctx);
            let mut arrivals = Vec::new();
            // Reserve the original window's slot while hidden: a later file-open can reveal
            // it without exceeding the same limit used when admitting a detach command.
            let mut room = super::MAX_DOCUMENT_WINDOWS.saturating_sub(self.windows.len() + 1);
            for index in 0..=self.windows.len() {
                let (source, viewport) = if index == 0 {
                    (&mut self.root, Some(ViewportId::ROOT))
                } else {
                    let window = &mut self.windows[index - 1];
                    (&mut window.app, window.viewport)
                };
                let Some((key, position)) = source.detach_request.take() else { continue };
                if let Some(reason) = source.document_windows_refusal() {
                    source.notify(reason);
                    continue;
                }
                if room == 0 {
                    source.notify_tr("Close a window before opening another document window");
                    continue;
                }
                let mut detached = None;
                if index == 0 {
                    detached = self.root.take_window(ctx, key);
                } else {
                    with_shared(&mut self.root, &mut self.windows[index - 1].app, |app| detached = app.take_window(ctx, key));
                }
                if let Some(app) = detached {
                    arrivals.push((app, position, viewport));
                    room -= 1;
                }
            }
            for (app, position, viewport) in arrivals {
                self.next = self.next.saturating_add(1);
                let size = Vec2::new(1100.0, 760.0);
                let placement = WindowHost::of(ctx)
                    .positions_reported()
                    .then(|| {
                        let (inner, native_scale) = ctx.input(|input| {
                            viewport
                                .and_then(|id| input.raw.viewports.get(&id))
                                .map_or((None, None), |source| (source.inner_rect, source.native_pixels_per_point))
                        });
                        let position = position.or_else(|| inner.map(|rect| rect.min + Vec2::splat(32.0)))?;
                        let monitors = WindowHost::of(ctx).monitors();
                        let zoom = ctx.zoom_factor();
                        let source_scale = native_scale.map_or_else(|| ctx.pixels_per_point(), |native| native * zoom);
                        let pointer_px = Rect::from_min_size(position * source_scale, Vec2::splat(1.0));
                        let (size, origin_px) =
                            craft::behavior::placement::monitor_of(&monitors, pointer_px).map_or((size, pointer_px.min), |monitor| {
                                let min = Vec2::from(crate::MIN_WINDOW_SIZE);
                                let size = craft::behavior::placement::capped(size * zoom, monitor, Vec2::ZERO, min * zoom) / zoom;
                                (size, clamp_window_origin(pointer_px.min, size, monitor, zoom))
                            });
                        let origin = window_origin_points(origin_px, source_scale, 1.0)?;
                        Some((Rect::from_min_size(origin, size), origin_px))
                    })
                    .flatten();
                self.windows.push(Window {
                    key: self.next,
                    app,
                    initial_rect: placement.map(|(rect, _)| rect),
                    initial_origin_px: placement.filter(|_| self.require_native).map(|(_, origin)| origin),
                    focus_requested: false,
                    viewport: None,
                    #[cfg(target_os = "linux")]
                    clipboard_ready: false,
                });
                ctx.request_repaint();
            }
            self.update_window_count();
        }

        fn update_window_count(&mut self) {
            self.root.document_window_count = self.windows.len() + 1;
            self.root.open_document_window_count = self.windows.len() + usize::from(!self.root_hidden);
            for window in &mut self.windows {
                window.app.document_window_count = self.root.document_window_count;
                window.app.open_document_window_count = self.root.open_document_window_count;
            }
        }

        /// Deliver queued commands before changing the app that owns their viewport.
        fn drain_frame_output(&mut self, ctx: &egui::Context) {
            let output = craft::ui::runtime::frame::take_output(ctx);
            if let Some(key) = self.command_window {
                if let Some(window) = self.windows.iter_mut().find(|window| window.key == key) {
                    let viewport = window.viewport.unwrap_or(ViewportId::ROOT);
                    with_shared(&mut self.root, &mut window.app, |app| app.handle_frame_output(ctx, output, viewport));
                }
            } else {
                self.root.handle_frame_output(ctx, output, ViewportId::ROOT);
            }
        }

        fn command_owner(&self) -> Option<u64> {
            self.command_window
                .filter(|key| self.windows.iter().any(|window| window.key == *key))
                .or_else(|| self.root_hidden.then(|| self.windows.last().map(|window| window.key)).flatten())
        }

        fn release_finished_root_quit(&mut self) {
            // A hidden or still-closing root needs its first close's session snapshot.
            // Only a reopened, live window can hold the stale completed guard.
            let quitting = self.quitting;
            if self.root_hidden || self.root.window_close_ready || (!quitting && self.root.window_close_requested) {
                return;
            }
            if self.root.close_guard.as_ref().is_some_and(|guard| guard.scope() == craft::quit::CloseScope::Quit && guard.is_finished()) {
                if quitting && self.quit_window == Some(0) {
                    // This stage is restarting, not being cancelled. Other stages
                    // keep the root waiting until their own question is answered.
                    self.root.window_close_requested = true;
                }
                self.root.close_guard = None;
                self.root.close_guard_dialog = None;
                // The host's closing_settings keeps the original combined snapshot
                // during application Quit. A fresh root guard needs a fresh keeper.
                self.root.session_keeper.quit_cancelled();
            }
        }

        fn forward_hidden_notices(&mut self, ctx: &egui::Context) {
            if !self.root_hidden || self.root.posted_notices.is_empty() {
                return;
            }
            let owner = self.command_owner();
            if let Some(window) =
                self.windows.iter_mut().filter(|window| !window.app.window_close_ready).min_by_key(|window| usize::from(Some(window.key) != owner))
            {
                window.app.posted_notices.append(&mut self.root.posted_notices);
                window.focus_requested = true;
                if let Some(viewport) = window.viewport {
                    window.app.show_document_window(ctx, viewport);
                }
                ctx.request_repaint();
            }
        }

        fn reveal_root(&mut self, ctx: &egui::Context) {
            let ready = !self.root.views.is_empty()
                || self.root.combine_showing()
                || self.root.password_prompt.is_some()
                || (self.root.has_unfinished_opens() && self.root.open_commands_blocked())
                || (self.windows.is_empty() && !self.root.posted_notices.is_empty());
            if !self.root_hidden || !ready {
                return;
            }
            let quitting = self.quitting;
            self.root_hidden = false;
            self.release_finished_root_quit();
            if !quitting {
                self.closing_settings = None;
            }
            self.update_window_count();
            self.root.show_document_window(ctx, ViewportId::ROOT);
        }

        /// Wayland cannot hide the event-loop window. Keep a remaining document in that
        /// window instead, retaining its drafts and pending work as well as its views.
        #[cfg(target_os = "linux")]
        fn rehome_to_root(&mut self, ctx: &egui::Context) {
            if self.windows.is_empty() {
                return;
            }
            // A root UI command may have arrived after its close was approved. Apply it
            // to its original owner while those views still exist, then ask again if needed.
            self.drain_frame_output(ctx);
            self.recheck_closes(ctx);
            if !self.root.window_close_ready {
                return;
            }
            for index in (0..self.root.views.len()).rev() {
                self.root.close_tab(index);
            }
            let mut window = self.windows.remove(0);
            std::mem::swap(&mut self.root, &mut window.app);
            self.root.detached_document_window = false;
            // These services belong to the process, while the rest of the app follows
            // the document window being moved into the original OS viewport.
            std::mem::swap(&mut self.root.session, &mut window.app.session);
            std::mem::swap(&mut self.root.watch, &mut window.app.watch);
            std::mem::swap(&mut self.root.watch_changes, &mut window.app.watch_changes);
            std::mem::swap(&mut self.root.autosave, &mut window.app.autosave);
            std::mem::swap(&mut self.root.last_views, &mut window.app.last_views);
            std::mem::swap(&mut self.root.export_folders, &mut window.app.export_folders);
            std::mem::swap(&mut self.root.page_clipboard, &mut window.app.page_clipboard);
            std::mem::swap(&mut self.root.comment_clipboard, &mut window.app.comment_clipboard);
            std::mem::swap(&mut self.root.bookmark_clipboard, &mut window.app.bookmark_clipboard);
            std::mem::swap(&mut self.root.object_clipboard, &mut window.app.object_clipboard);
            std::mem::swap(&mut self.root.object_clip_mark, &mut window.app.object_clip_mark);
            std::mem::swap(&mut self.root.intake, &mut window.app.intake);
            std::mem::swap(&mut self.root.settings, &mut window.app.settings);
            std::mem::swap(&mut self.root.updater, &mut window.app.updater);
            std::mem::swap(&mut self.root.control, &mut window.app.control);
            std::mem::swap(&mut self.root.control_server, &mut window.app.control_server);
            std::mem::swap(&mut self.root.control_epoch, &mut window.app.control_epoch);
            std::mem::swap(&mut self.root.agents, &mut window.app.agents);
            std::mem::swap(&mut self.root.agent_guard, &mut window.app.agent_guard);
            std::mem::swap(&mut self.root.agent_folders, &mut window.app.agent_folders);
            std::mem::swap(&mut self.root.agent_input, &mut window.app.agent_input);
            std::mem::swap(&mut self.root.retired_agent_command_guard, &mut window.app.retired_agent_command_guard);
            std::mem::swap(&mut self.root.os_events, &mut window.app.os_events);
            std::mem::swap(&mut self.root.at_exit, &mut window.app.at_exit);
            self.root.window_title.clear();
            self.root.page_title.clear();
            if self.root.wayland_clipboard && !window.clipboard_ready {
                self.root.use_wayland_clipboard(ctx);
            }
            self.root_hidden = false;
            if !self.quitting {
                self.closing_settings = None;
            }
            if self.quit_window == Some(0) {
                self.quit_window = None;
            } else if self.quit_window == Some(window.key) {
                self.quit_window = Some(0);
            }
            if self.command_window == Some(window.key) {
                self.command_window = None;
            }
            if self.focus_window == Some(window.key) {
                self.focus_window = None;
            }
            self.update_window_count();
            self.sync_pending_paths();
            self.root.notify_tr("The remaining document window moved into this window");
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        }

        fn sync_pending_paths(&self) {
            let mut paths = Vec::new();
            for app in std::iter::once(&self.root).chain(self.windows.iter().map(|window| &window.app)) {
                paths.extend(app.pending_opens.iter().filter_map(|open| open.path.clone()));
                paths.extend(app.password_prompt.as_ref().and_then(|prompt| prompt.path.clone()));
            }
            self.root.window_open_paths.replace(paths);
        }

        fn route_opens(&mut self, ctx: &egui::Context) {
            let mut requests: Vec<_> = std::mem::take(&mut self.root.window_open_requests).into_iter().map(|request| (0, request)).collect();
            for (index, window) in self.windows.iter_mut().enumerate() {
                requests.extend(std::mem::take(&mut window.app.window_open_requests).into_iter().map(|request| (index + 1, request)));
            }
            requests.sort_by_key(|(_, request)| request.order);
            for (source, mut request) in requests {
                if let super::WindowOpenTarget::Attachment { doc, identity, .. } = &request.target
                    && let Some(id) = std::iter::once(&self.root)
                        .chain(self.windows.iter().map(|window| &window.app))
                        .flat_map(|app| &app.views)
                        .find(|view| {
                            view.from_attachment.as_ref().is_some_and(|(parent, origin)| parent == doc && origin.matches(identity))
                                && self.root.session.get(view.id).is_some()
                        })
                        .map(|view| view.id)
                {
                    request.target = super::WindowOpenTarget::Document(id);
                }
                if let super::WindowOpenTarget::Pending { path, .. } = &request.target
                    && let Some(doc) =
                        self.root.session.docs().iter().find(|doc| doc.path.as_deref().is_some_and(|open| crate::app::same_file(open, path)))
                {
                    request.target = super::WindowOpenTarget::Document(doc.id);
                }
                let owner = std::iter::once(&self.root).chain(self.windows.iter().map(|window| &window.app)).position(|app| match &request.target {
                    super::WindowOpenTarget::Document(doc) => app.views.iter().any(|view| view.id == *doc),
                    super::WindowOpenTarget::Attachment { .. } => false,
                    super::WindowOpenTarget::Pending { path, .. } => {
                        app.pending_opens.iter().any(|open| open.path.as_deref().is_some_and(|open| crate::app::same_file(open, path)))
                            || app
                                .password_prompt
                                .as_ref()
                                .and_then(|prompt| prompt.path.as_deref())
                                .is_some_and(|open| crate::app::same_file(open, path))
                    }
                });
                let focused = request.activate || !request.commands.is_empty();
                let owner = owner.unwrap_or(source);
                if owner != source {
                    // Group identifiers are local to the window that requested the open.
                    request.group = None;
                }
                if owner == 0 {
                    let Some(request) = self.root.hold_window_open(request) else { continue };
                    self.root.accept_window_open(ctx, request);
                    if focused && !self.root_hidden {
                        self.root.show_document_window(ctx, ViewportId::ROOT);
                    }
                } else if let Some(window) = self.windows.get_mut(owner - 1) {
                    let Some(request) = window.app.hold_window_open(request) else { continue };
                    with_shared(&mut self.root, &mut window.app, |app| app.accept_window_open(ctx, request));
                    if focused {
                        window.focus_requested = true;
                        if let Some(viewport) = window.viewport {
                            window.app.show_document_window(ctx, viewport);
                        }
                    }
                }
                ctx.request_repaint();
            }
            // Routing may have restarted an open whose original owner went away.
            // Publish those jobs before the next window can request the same file.
            self.sync_pending_paths();
        }

        fn update_quit_response(&mut self, ctx: &egui::Context) {
            if self.root.control.is_none() {
                return;
            }
            let mut needs_confirmation = self.root.unapproved_close_work();
            for window in &mut self.windows {
                if needs_confirmation {
                    break;
                }
                with_shared(&mut self.root, &mut window.app, |app| needs_confirmation = app.unapproved_close_work());
            }
            ctx.data_mut(|data| data.insert_temp(egui::Id::unique("pdfcraft-quit-needs-confirmation"), needs_confirmation));
        }

        /// Gather one window's decisions at a time without closing any of its tabs.
        fn advance_application_quit(&mut self, ctx: &egui::Context) {
            let requested = ctx.data_mut(|data| data.remove_temp::<bool>(egui::Id::unique("pdfcraft-application-quit"))).unwrap_or(false);
            if requested && !self.quitting {
                self.closing_settings = Some(self.combined_settings());
                self.quitting = true;
                self.root.deferred_window_quit = Some(Vec::new());
                for window in &mut self.windows {
                    window.app.deferred_window_quit = Some(Vec::new());
                }
            }
            if !self.quitting {
                return;
            }
            if let Some(key) = self.quit_window {
                let app = if key == 0 { Some(&self.root) } else { self.windows.iter().find(|window| window.key == key).map(|window| &window.app) };
                if let Some(app) = app
                    && !app.window_close_ready
                {
                    if !app.window_close_requested && !app.quitting() {
                        // Cancel or a failed save leaves all windows, tabs and drafts intact.
                        self.quitting = false;
                        self.quit_window = None;
                        self.closing_settings = None;
                        self.root.cancel_deferred_quit(ctx);
                        for window in &mut self.windows {
                            window.app.cancel_deferred_quit(ctx);
                        }
                    }
                    return;
                }
                self.quit_window = None;
            }
            let next = if !self.root_hidden && !self.root.window_close_ready {
                self.root.deferred_window_quit.get_or_insert_with(Vec::new);
                self.root.window_close_requested = true;
                Some(0)
            } else {
                self.windows.iter_mut().find(|window| !window.app.window_close_ready).map(|window| {
                    window.app.deferred_window_quit.get_or_insert_with(Vec::new);
                    window.app.window_close_requested = true;
                    window.focus_requested = true;
                    window.key
                })
            };
            self.quit_window = next;
            if next == Some(0) && self.root.unapproved_close_work() {
                self.root.show_document_window(ctx, ViewportId::ROOT);
                #[cfg(target_os = "linux")]
                if WindowHost::of(ctx).shell().backend == craft::host::target::Backend::Wayland {
                    ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                }
            }
            if next.is_some() {
                ctx.request_repaint();
            }
        }

        fn recheck_closes(&mut self, ctx: &egui::Context) {
            fn recheck(app: &mut PdfCraftApp, ctx: &egui::Context, request_again: bool) {
                // The UI can commit work after logic approved the close in this frame.
                if app.window_close_ready && (app.unapproved_close_work() || app.has_unfinished_opens()) {
                    app.window_close_ready = false;
                    app.window_close_requested = request_again;
                    ctx.request_repaint();
                }
            }
            recheck(&mut self.root, ctx, !self.quitting || self.quit_window == Some(0));
            for window in &mut self.windows {
                let request_again = !self.quitting || self.quit_window == Some(window.key);
                with_shared(&mut self.root, &mut window.app, |app| recheck(app, ctx, request_again));
            }
        }

        fn finish_close_pass(&mut self, ctx: &egui::Context) {
            self.recheck_closes(ctx);
            self.advance_application_quit(ctx);
            // A job holds its own window, but only application Quit waits for all windows.
            let can_close = |app: &PdfCraftApp| app.window_close_ready && !app.print_tasks.spooling() && !app.has_pending_exports();
            let root_close_ready = !self.root_hidden && can_close(&self.root);
            let all_children_ready = self.windows.iter().all(|window| can_close(&window.app));
            if self.quitting && ((!self.root_hidden && !root_close_ready) || !all_children_ready) {
                return;
            }
            // Save while closed windows still hold their quit-time session snapshots.
            if root_close_ready || self.windows.iter().any(|window| can_close(&window.app)) {
                if self.closing_settings.is_none() && (self.root_hidden || root_close_ready) && all_children_ready {
                    self.closing_settings = Some(self.combined_settings());
                }
                self.save_all();
            }
            if self.quitting {
                self.quitting = false;
                self.quit_window = None;
                self.root.deferred_window_quit = None;
                for index in (0..self.root.views.len()).rev() {
                    self.root.close_tab(index);
                }
            }
            for window in self.windows.iter_mut().filter(|window| can_close(&window.app)) {
                with_shared(&mut self.root, &mut window.app, |app| {
                    for index in (0..app.views.len()).rev() {
                        app.close_tab(index);
                    }
                });
            }
            self.windows.retain(|window| !can_close(&window.app));
            self.update_window_count();
            self.reveal_root(ctx);
            if root_close_ready {
                #[cfg(target_os = "linux")]
                if !self.windows.is_empty() && self.require_native && !WindowHost::of(ctx).positions_reported() {
                    // Rehoming drains queued work and rechecks the approval before moving any views.
                    self.rehome_to_root(ctx);
                    return;
                }
                // Consume the approval only after the last check for work that still needs this root.
                self.root.window_close_ready = false;
                self.root.window_close_requested = false;
                if self.windows.is_empty() {
                    self.root.managed_windows = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    for index in (0..self.root.views.len()).rev() {
                        self.root.close_tab(index);
                    }
                    // Closing just the original window ends its own save decision.
                    // Do not carry its document list into a later application quit.
                    self.root.cancel_deferred_quit(ctx);
                    self.root.close_combine_tab(ctx);
                    self.root_hidden = true;
                    self.update_window_count();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            } else if self.root_hidden
                && self.windows.is_empty()
                && self.root.views.is_empty()
                && !self.root.combine_showing()
                && self.root.pending_opens.is_empty()
                && self.root.window_open_requests.is_empty()
                && self.root.password_prompt.is_none()
            {
                self.root.managed_windows = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        fn save_all(&mut self) {
            let mut snapshot = self.combined_settings();
            if let Some(closing) = &self.closing_settings {
                // Only the reopen list is frozen. Preferences and remembered views
                // keep following changes until the final window has actually closed.
                snapshot.session.last_session.clone_from(&closing.session.last_session);
            }
            if let Some(store) = self.root.settings.as_mut() {
                store.set(snapshot);
                if let Err(error) = store.flush() {
                    log::warn!("the preferences could not be written: {error}");
                }
            }
        }

        fn combined_settings(&mut self) -> crate::settings::PdfCraftSettings {
            let mut snapshot = self.root.settings_snapshot();
            let mut session = if self.root_hidden { Default::default() } else { self.root.session_to_save() };
            // Live views take priority over remembered records, including a stale
            // record for a document that moved to another window.
            let mut last_views: Vec<crate::persist::last_view::LastView> = Vec::new();
            for record in (0..self.root.views.len()).filter_map(|index| self.root.view_to_remember(index)) {
                if !last_views.iter().any(|saved| saved.path == record.path) {
                    last_views.push(record);
                }
            }
            for window in &mut self.windows {
                let mut child = Default::default();
                with_shared(&mut self.root, &mut window.app, |app| {
                    child = app.session_to_save();
                    for record in (0..app.views.len()).filter_map(|index| app.view_to_remember(index)) {
                        if !last_views.iter().any(|saved| saved.path == record.path) {
                            last_views.push(record);
                        }
                    }
                });
                for mut document in child.documents {
                    if !session.documents.iter().any(|open| open.path == document.path) {
                        document.window = Some(window.key.to_string());
                        session.documents.push(document);
                    }
                }
                if session.active.is_none() {
                    session.active = child.active;
                }
            }
            for record in &self.root.last_views {
                if !last_views.iter().any(|saved| saved.path == record.path) {
                    last_views.push(record.clone());
                }
            }
            last_views.truncate(crate::persist::last_view::MAX_REMEMBERED);
            snapshot.layout.last_views = serde_json::to_string(&last_views).ok();
            session.documents.truncate(craft::platform::session::MAX_DOCUMENTS);
            snapshot.session.last_session = self.root.reopen_last_session.then(|| serde_json::to_string(&session).ok()).flatten();
            snapshot
        }
    }

    impl PdfCraftApp {
        fn show_document_window(&mut self, ctx: &egui::Context, viewport: ViewportId) {
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Visible(true));
            self.bring_viewport_to_front(ctx, viewport);
        }

        /// Deliver this window's UI commands before another window can produce output.
        fn finish_window_output(&mut self, ctx: &egui::Context, earlier: Option<craft::ui::runtime::frame::FrameOutput>) {
            let mut output = earlier.unwrap_or_default();
            let mut current = craft::ui::runtime::frame::take_output(ctx);
            output.fired.append(&mut current.fired);
            output.declined.append(&mut current.declined);
            // One delivery keeps the rejected-field-input guard across both command lists.
            self.handle_frame_output(ctx, output, ctx.viewport_id());
        }

        fn take_window(&mut self, ctx: &egui::Context, key: u64) -> Option<Self> {
            if !self.can_detach_tab(key) {
                return None;
            }
            let index = self.tab_with_key(key)?;
            let id = self.views.get(index)?.id;
            let active = self.active.and_then(|i| self.views.get(i)).map(|view| view.view_key());
            let mut child = Self::new(ctx);
            child.clipboard_copy_generation.clone_from(&self.clipboard_copy_generation);
            child.initialize_window_preferences(self);
            child.window_title = self.session.get(id).map_or_else(|| "PdfCraft".to_owned(), |doc| format!("{} — PdfCraft", doc.name));
            child.page_title.clone_from(&child.window_title);
            child.recovered.clear();
            child.recovery.clone_from(&self.recovery);
            child.managed_windows = true;
            child.detached_document_window = true;
            child.window_open_paths = self.window_open_paths.clone();
            child.startup_superseded = true;
            child.set_startup_update_check(false);
            child.mode = self.mode;
            child.mode_override = self.mode_override;
            child.quick_tool = self.quick_tool;
            child.printer_source.clone_from(&self.printer_source);
            child.two_sided_source.clone_from(&self.two_sided_source);
            child.os_key_store_ids = self.os_key_store_ids;
            #[cfg(target_os = "windows")]
            {
                child.raise_document_window = self.raise_document_window;
            }
            child.renderer.clone_from(&self.renderer);
            child.build_commit.clone_from(&self.build_commit);
            child.build_date.clone_from(&self.build_date);
            child.build_version.clone_from(&self.build_version);
            #[cfg(target_os = "linux")]
            {
                child.wayland_clipboard = self.wayland_clipboard;
            }
            child.ocr_verify.dictionary_dir.clone_from(&self.ocr_verify.dictionary_dir);
            // Move every view of this document together: split-view typing stays with its
            // document and cannot be lost by closing a view left in another window.
            let mut kept = Vec::new();
            for mut view in self.views.drain(..) {
                if view.id == id {
                    view.group = None;
                    child.views.push(view);
                } else {
                    kept.push(view);
                }
            }
            self.views = kept;
            child.active = child.tab_with_key(key);
            if child.views.len() > 1 {
                child.panes.split = self.panes.split;
            } else if let Some(view) = child.views.first_mut() {
                view.pane.place = crate::panes::Place::Main;
                view.pane.placed = true;
            }
            self.active = active.and_then(|key| self.tab_with_key(key).or_else(|| self.views.len().checked_sub(1).map(|last| index.min(last))));
            self.tab_groups.retain(|group| self.views.iter().any(|view| view.group == Some(group.id)));
            self.panes.tab_menu = None;
            if self.recovered_paths.remove(&id) {
                child.recovered_paths.insert(id);
            }
            // An automatic recognition also belongs to this window when it is on the redo stack.
            if let Some(doc) = self.session.get(id) {
                child.auto_ocr_steps.extend(self.auto_ocr_steps.extract_if(.., |step| doc.holds_step(*step)));
            }
            if self.placed_signatures.remove(&id) {
                child.placed_signatures.insert(id);
            }
            if self.attachment_tabs.remove(&id) {
                child.attachment_tabs.insert(id);
            }
            if let Some(zone) = self.attachment_zones.remove(&id) {
                child.attachment_zones.insert(id, zone);
            }
            Some(child)
        }
    }

    impl eframe::App for NativeWindows {
        fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
            if input.events.iter().rev().find_map(|event| match event {
                egui::Event::WindowFocused(focused) => Some(*focused),
                _ => None,
            }) == Some(true)
            {
                if input.viewport_id == ViewportId::ROOT {
                    self.focus_window = None;
                    self.focus_event_seen = true;
                } else if let Some(window) = self.windows.iter().find(|window| window.viewport == Some(input.viewport_id)) {
                    self.focus_window = Some(window.key);
                    self.focus_event_seen = true;
                }
            }
            if input.viewport_id == ViewportId::ROOT {
                // A late OS close belongs to the window we already hid. Consume it before
                // logic can defer it onto an incoming open. Leave the final process exit intact.
                if self.root_hidden
                    && self.root.managed_windows
                    && let Some(root) = input.viewports.get_mut(&ViewportId::ROOT)
                {
                    root.events.retain(|event| !matches!(event, egui::ViewportEvent::Close));
                }
                if self.require_native {
                    let fullscreen = input.viewports.get(&ViewportId::ROOT).is_some_and(|info| info.fullscreen == Some(true));
                    self.update_native_window_availability(&WindowHost::of(ctx), fullscreen || self.root.screen_mode.is_full_screen());
                }
                // Only the root owns the agent connection, even when a detached window has focus.
                crate::agents::sync(&mut self.root, ctx);
                // Output belongs to the preceding frame, even if OS focus moved meanwhile.
                self.drain_frame_output(ctx);
                // Viewport snapshots can lag a focus event by several passes. Use them
                // only at startup, before the OS has identified a command owner.
                if !self.focus_event_seen {
                    let root_focused = input.viewports.get(&ViewportId::ROOT).is_some_and(|info| info.focused == Some(true));
                    if root_focused {
                        self.focus_window = None;
                    } else {
                        let mut focused = self.windows.iter().filter(|window| {
                            window
                                .viewport
                                .filter(|viewport| *viewport != ViewportId::ROOT)
                                .and_then(|viewport| input.viewports.get(&viewport))
                                .is_some_and(|info| info.focused == Some(true))
                        });
                        if let Some(window) = focused.next()
                            && focused.next().is_none()
                        {
                            self.focus_window = Some(window.key);
                        }
                    }
                }
                let input_host = WindowHost::of(ctx);
                // The control channel injects input into ROOT, the same viewport its
                // state, inspection and screenshots describe. Physical keys still
                // follow the native focus owner.
                let injected = !input_host.injected_idle();
                self.command_window = if injected { None } else { self.focus_window };
                if injected && self.root_hidden {
                    input_host.withdraw_injected(ViewportId::ROOT);
                } else if !injected {
                    self.command_window = self.command_owner();
                }
                if let Some(index) = self.command_owner().and_then(|key| self.windows.iter().position(|window| window.key == key)) {
                    #[cfg(target_os = "windows")]
                    if let Some(frame) = self.root.window_frame.as_mut() {
                        frame();
                    }
                    self.root.control_before_input(ctx);
                    with_shared(&mut self.root, &mut self.windows[index].app, |app| app.raw_input_hook(ctx, input));
                } else {
                    self.root.raw_input_hook(ctx, input);
                }
            }
        }

        fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            let _ = self.native_windows_ready(ctx);
            self.advance_application_quit(ctx);
            self.update_quit_response(ctx);
            self.root.logic(ctx, frame);
            if self.root_hidden {
                // A delayed close event must not approve closing an already hidden root,
                // even if an incoming open reveals it again in this pass.
                self.root.window_close_ready = false;
            }
            self.route_opens(ctx);
            self.forward_hidden_notices(ctx);
            self.reveal_root(ctx);
            let window_host = WindowHost::of(ctx);
            let root_obscured = self.root_hidden || !window_host.visible();
            if !self.root_hidden && !window_host.visible() && !self.root.window_close_ready && self.root.quitting() {
                self.root.bring_viewport_to_front(ctx, ViewportId::ROOT);
            }
            // When no viewport is being painted, worker wakes must still let a
            // close-ready window drain its jobs and finish closing. Otherwise
            // leave the commit to UI, which may still receive input this pass.
            let mut child_unmounted = false;
            let all_obscured = root_obscured
                && ctx.input(|input| {
                    self.windows.iter().all(|window| {
                        window.viewport.and_then(|viewport| input.raw.viewports.get(&viewport)).is_some_and(|info| info.visible() == Some(false))
                    })
                });
            if all_obscured {
                let mut close_ready = self.root.window_close_ready;
                let mut completed_notices = Vec::new();
                for window in self.windows.iter_mut().filter(|window| window.app.window_close_ready) {
                    window.app.poll_print();
                    window.app.poll_export();
                    completed_notices.append(&mut window.app.posted_notices);
                    close_ready = true;
                }
                // Do not reopen an empty, already closed root to display a job notice.
                if !self.root_hidden && !self.root.window_close_ready {
                    self.root.posted_notices.append(&mut completed_notices);
                } else if let Some(window) = self.windows.iter_mut().find(|window| !window.app.window_close_ready) {
                    window.app.posted_notices.append(&mut completed_notices);
                }
                if close_ready {
                    let before = self.windows.len();
                    self.finish_close_pass(ctx);
                    child_unmounted = self.windows.len() < before;
                }
            }
            // A native restore wakes the event loop, but eframe checks a cached
            // minimized flag before it runs an immediate child's next UI pass.
            let restored = all_obscured
                && self.restored_document.is_some_and(|check| {
                    self.windows.iter().any(|window| {
                        ctx.input(|input| {
                            window.viewport.and_then(|id| input.raw.viewports.get(&id)).is_some_and(|info| info.minimized == Some(true))
                        }) && check(&window.app.window_title)
                    })
                });
            // Visible descendants already drive the parent UI. A hidden host needs
            // one UI pass for pending child actions or to remove unmounted viewports.
            if root_obscured
                && self.root.managed_windows
                && !self.hidden_close_paint_pending
                && (child_unmounted
                    || restored
                    || self.windows.iter().any(|window| {
                        window.app.window_close_requested
                            || window.focus_requested
                            || window.viewport.is_some_and(|viewport| {
                                ctx.input(|input| input.raw.viewports.get(&viewport).is_some_and(egui::ViewportInfo::close_requested))
                            })
                    }))
            {
                self.hidden_close_paint_pending = true;
                window_host.paint_while_hidden();
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            let ctx = ui.ctx().clone();
            self.hidden_close_paint_pending = false;
            // Input-stage commands belong to the owner selected before this pass. Hold
            // them until its UI has had a chance to refuse field typing for a key command.
            let input_owner = self.command_window;
            let mut input_output = Some(craft::ui::runtime::frame::take_output(&ctx));
            if !self.root_hidden {
                self.root.ui(ui, frame);
                let earlier = if input_owner.is_none() { input_output.take() } else { None };
                self.root.finish_window_output(&ctx, earlier);
            }
            let require_native = self.require_native;
            let show_native_windows = self.native_windows_ready(&ctx);
            if !show_native_windows {
                self.keep_unmounted_window_positions(&ctx);
            }
            for window in &mut self.windows {
                if !show_native_windows {
                    continue;
                }
                window.app.sync_window_preferences(&self.root);
                let colors = self.root.reading_colors;
                let title = window.app.window_title.clone();
                let focus = std::mem::take(&mut window.focus_requested);
                let mut viewport = window.viewport;
                let mut gained_focus = false;
                #[cfg(target_os = "linux")]
                let mut clipboard_ready = window.clipboard_ready;
                let initial_rect = window.initial_rect.take();
                let mut child_scale = None;
                let completed = with_shared(&mut self.root, &mut window.app, |app| {
                    if app.reading_colors != colors {
                        app.set_reading_colors(colors);
                    }
                    let mut document = DocumentWindow::new(title).id(egui::Id::unique(("pdfcraft-document-window", window.key))).overlay(|overlay| {
                        overlay.size_limits(craft::ui::contract::overlay::SizeLimits::at_least(Vec2::from(crate::MIN_WINDOW_SIZE)))
                    });
                    if let Some(rect) = initial_rect {
                        document = document.first_placed(rect);
                    }
                    let shown = document.show(ui, |ui, _| {
                        let ctx = ui.ctx().clone();
                        if require_native && ctx.viewport_id() == ViewportId::ROOT {
                            return;
                        }
                        viewport = Some(ctx.viewport_id());
                        if ctx.viewport_id() != ViewportId::ROOT {
                            child_scale = ctx.input(|input| input.viewport().native_pixels_per_point);
                        }
                        PdfCraftApp::mark_document_viewport(&ctx);
                        gained_focus = ctx.viewport_id() != ViewportId::ROOT
                            && ctx.input(|input| {
                                input.raw.events.iter().rev().find_map(|event| match event {
                                    egui::Event::WindowFocused(focused) => Some(*focused),
                                    _ => None,
                                }) == Some(true)
                            });
                        #[cfg(target_os = "linux")]
                        if !clipboard_ready {
                            if app.wayland_clipboard {
                                app.use_wayland_clipboard(&ctx);
                            }
                            clipboard_ready = true;
                        }
                        if focus {
                            app.show_document_window(&ctx, ctx.viewport_id());
                        }
                        let close_needs_attention = ctx.input(|input| {
                            input.viewport().minimized == Some(true) && (app.window_close_requested || input.viewport().close_requested())
                        }) && app.work_at_risk();
                        if close_needs_attention {
                            app.bring_viewport_to_front(&ctx, ctx.viewport_id());
                        }
                        app.logic(&ctx, frame);
                        app.ui(ui, frame);
                        let earlier = if input_owner == Some(window.key) { input_output.take() } else { None };
                        app.finish_window_output(&ctx, earlier);
                    });
                    if shown.output.close_requested.is_some() {
                        app.window_close_requested = true;
                        ctx.request_repaint();
                    }
                });
                window.viewport = viewport;
                if initial_rect.is_some() && window.initial_origin_px.is_some() {
                    // The provisional placement creates the window. Wait one pass for
                    // the created viewport's own scale to correct its desktop origin.
                    ctx.request_repaint();
                } else if let (Some(viewport), Some(origin_px), Some(scale)) = (viewport, window.initial_origin_px, child_scale)
                    && let Some(origin) = window_origin_points(origin_px, scale, ctx.zoom_factor())
                {
                    ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::OuterPosition(origin));
                    window.initial_origin_px = None;
                }
                if gained_focus {
                    self.focus_window = Some(window.key);
                    self.focus_event_seen = true;
                    ctx.request_repaint();
                }
                #[cfg(target_os = "linux")]
                {
                    window.clipboard_ready = clipboard_ready;
                }
                if completed {
                    self.root.sync_window_preferences(&window.app);
                    if window.app.reading_colors != colors {
                        self.root.set_reading_colors(window.app.reading_colors);
                    }
                }
            }
            if let Some(output) = input_output {
                if let Some(key) = input_owner {
                    if let Some(window) = self.windows.iter_mut().find(|window| window.key == key) {
                        let viewport = window.viewport.unwrap_or(ViewportId::ROOT);
                        with_shared(&mut self.root, &mut window.app, |app| app.handle_frame_output(&ctx, output, viewport));
                    }
                } else {
                    self.root.handle_frame_output(&ctx, output, ViewportId::ROOT);
                }
            }
            self.route_opens(&ctx);
            // The input guard belongs to the host and stays in force until the window that
            // received the input has delivered its frame commands.
            self.root.settle_agent_input(&ctx);
            self.forward_hidden_notices(&ctx);
            self.reveal_root(&ctx);
            self.collect(&ctx);
            self.finish_close_pass(&ctx);
        }

        fn save(&mut self, _storage: &mut dyn eframe::Storage) {
            #[cfg(target_os = "windows")]
            if let Some(save) = &self.root.save_window_placement {
                save(_storage);
            }
            self.save_all();
        }

        fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
            self.root.on_exit(gl);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use egui::{Event, Key, Modifiers, PointerButton, Pos2};
        use egui_kittest::{Harness, kittest::Queryable};

        mod lifecycle;

        #[test]
        fn a_background_export_only_holds_its_own_window_close() {
            for root_busy in [false, true] {
                let ctx = egui::Context::default();
                let mut host = NativeWindows::new(app());
                let key = host.root.views[0].view_key();
                assert!(host.root.request_detach_tab(key, None));
                host.collect(&ctx);
                host.root.window_close_ready = true;
                host.windows[0].app.window_close_ready = true;
                let busy = if root_busy { &mut host.root } else { &mut host.windows[0].app };
                let doc = busy.views[0].id;
                busy.export_jobs = craft::host::queue::JobQueue::new(
                    std::sync::Arc::new(craft::host::ManualJobs::new()),
                    craft::host::Wake::none(),
                    Default::default(),
                );
                busy.export_jobs.submit(doc, craft::host::queue::Priority::VISIBLE, |_| "export complete".into());

                host.finish_close_pass(&ctx);

                if root_busy {
                    assert!(host.windows.is_empty());
                    assert!(host.root.window_close_ready);
                    assert!(!host.root_hidden);
                } else {
                    assert!(host.root_hidden);
                    assert_eq!(host.windows.len(), 1);
                    assert!(host.windows[0].app.window_close_ready);
                }
            }
        }

        fn app() -> PdfCraftApp {
            let ctx = egui::Context::default();
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&ctx, "language", "en").unwrap();
            let bytes = app.session.create_blank(300.0, 400.0, 3).unwrap();
            for name in ["first.pdf", "second.pdf", "third.pdf"] {
                app.open_bytes(&ctx, name, None, bytes.as_ref().clone()).unwrap();
            }
            app.managed_windows = true;
            app
        }

        #[test]
        fn copied_pages_can_be_pasted_between_document_windows_in_both_directions() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.active_ids().unwrap().1;
            let child_id = host.windows[0].app.active_ids().unwrap().1;
            let root_pages = host.root.session.get(root_id).unwrap().info.pages.len();
            let child_pages = host.root.session.get(child_id).unwrap().info.pages.len();
            host.root.copy_pages(&ctx, false);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.paste_pages(&ctx);
                child.views[0].select_pages(&[0, 1]);
                child.copy_pages(&ctx, false);
            }));
            assert!(host.root.session.get(child_id).unwrap().info.pages.len() > child_pages);
            host.root.paste_pages(&ctx);
            assert_eq!(host.root.session.get(root_id).unwrap().info.pages.len(), root_pages + 2);
            host.root.session.undo(root_id).unwrap();
            host.root.session.undo(child_id).unwrap();
            assert_eq!(host.root.session.get(root_id).unwrap().info.pages.len(), root_pages);
            assert_eq!(host.root.session.get(child_id).unwrap().info.pages.len(), child_pages);
        }

        #[test]
        fn copied_comments_can_be_pasted_between_document_windows_in_both_directions() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let source = host.root.active.unwrap();
            let root_id = host.root.views[source].id;
            let child_id = host.windows[0].app.views[0].id;
            let shape = pdfcraft_engine::Shape::Rectangle { rect: [10.0, 10.0, 50.0, 50.0] };
            let style = pdfcraft_engine::Style::default_for(&shape);
            assert!(host.root.apply_edit(
                &ctx,
                pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
                    page: 0,
                    shape,
                    style,
                    contents: "Copied comment".into(),
                    author: String::new(),
                })
            ));
            host.root.views[source].session.comments.select_only((0, 0));
            assert!(host.root.copy_selected_comments(source));
            let root_comments = host.root.session.get(root_id).unwrap().info.annotations.len();
            let child_comments = host.root.session.get(child_id).unwrap().info.annotations.len();
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert!(child.paste_comments(&ctx, 0, None, Some((0, [80.0, 80.0]))));
                child.views[0].session.comments.select_only((0, 0));
                assert!(child.copy_selected_comments(0));
            }));
            assert!(host.root.session.get(child_id).unwrap().info.annotations.len() > child_comments);
            assert!(host.root.paste_comments(&ctx, source, None, Some((0, [120.0, 120.0]))));
            assert!(host.root.session.get(root_id).unwrap().info.annotations.len() > root_comments);
            let mut unrelated = NativeWindows::new(app());
            assert!(!unrelated.root.paste_comments(&ctx, 0, None, Some((0, [80.0, 80.0]))), "separate hosts keep separate internal clipboards");
        }

        #[test]
        fn closing_a_window_waits_for_its_pending_open_and_password_prompt() {
            for encrypted in [false, true] {
                let ctx = egui::Context::default();
                let jobs = std::sync::Arc::new(craft::host::ManualJobs::new());
                let services = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).jobs(jobs.clone()).build());
                let mut root = PdfCraftApp::for_unit_tests_on(services);
                let bytes = root.session.create_blank(300.0, 400.0, 1).unwrap();
                root.open_bytes(&ctx, "source.pdf", None, bytes.as_ref().clone()).unwrap();
                let id = root.views[0].id;
                if encrypted {
                    root.session
                        .apply(
                            id,
                            pdfcraft_engine::Edit::Protect(pdfcraft_engine::Protection {
                                open_password: Some("test-password".into()),
                                ..Default::default()
                            }),
                        )
                        .unwrap();
                }
                let bytes = root.session.save_bytes(id).unwrap();
                root.close_tab(0);
                let child_bytes = root.session.create_blank(300.0, 400.0, 1).unwrap();
                root.open_bytes(&ctx, "child.pdf", None, child_bytes.as_ref().clone()).unwrap();
                let mut host = NativeWindows::new(root);
                let key = host.root.views[0].view_key();
                assert!(host.root.request_detach_tab(key, None));
                host.collect(&ctx);
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("opening.pdf").to_string_lossy().into_owned();
                std::fs::write(&path, bytes.as_slice()).unwrap();
                host.root.open_path(&path);
                host.root.window_close_ready = true;
                #[cfg(target_os = "linux")]
                host.rehome_to_root(&ctx);
                assert_eq!(host.windows.len(), 1, "the pending worker stays with its original app");
                host.recheck_closes(&ctx);
                assert!(!host.root.window_close_ready, "a worker must finish before its window closes");
                assert!(host.root.window_close_requested);
                jobs.run_all();
                host.root.poll_pending_opens(&ctx);
                if encrypted {
                    assert!(host.root.password_prompt.is_some());
                    host.root.window_close_ready = true;
                    #[cfg(target_os = "linux")]
                    host.rehome_to_root(&ctx);
                    assert_eq!(host.windows.len(), 1, "the waiting root must not be replaced");
                    host.recheck_closes(&ctx);
                    assert!(!host.root.window_close_ready, "the password question must remain available");
                    assert!(host.root.password_prompt.is_some());
                    let mut input = egui::RawInput::default();
                    input.viewports.get_mut(&ViewportId::ROOT).unwrap().minimized = Some(true);
                    let result = ctx.run_logic(&input, |ctx| host.root.run_close_path(ctx));
                    let commands = &result.viewport_commands[&ViewportId::ROOT];
                    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
                    assert_eq!(commands.contains(&egui::ViewportCommand::Focus), !cfg!(target_os = "windows"));
                    assert!(host.root.window_close_requested && !host.root.window_close_ready);
                } else {
                    assert!(host.root.pending_opens.is_empty());
                    assert!(!host.root.views.is_empty(), "the accepted file finishes opening");
                }
            }
        }

        #[test]
        fn closing_a_child_waits_for_a_routed_open_held_by_a_dialog() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("child.pdf").to_string_lossy().into_owned();
            let bytes = host.root.session.create_blank(300.0, 400.0, 1).unwrap();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            host.root.open_bytes(&ctx, "child.pdf", Some(path.clone()), bytes.as_ref().clone()).unwrap();
            let view = host.root.views.last().unwrap();
            let (id, key) = (view.id, view.view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert!(child.execute(&ctx, "export.text"));
                assert!(child.modal_open());
            }));
            assert_eq!(host.root.open_path_then(&ctx, &path, Some("page.insert_blank")), crate::OpenOutcome::Focused);
            host.route_opens(&ctx);
            assert!(!host.windows[0].app.window_open_requests.is_empty());

            host.windows[0].app.window_close_ready = true;
            host.recheck_closes(&ctx);
            assert!(!host.windows[0].app.window_close_ready, "the held open must not be dropped on close");
            let pages = host.root.session.get(id).unwrap().info.pages.len();
            host.windows[0].app.set_option(&ctx, "dialog", "none").unwrap();
            host.route_opens(&ctx);
            assert!(host.windows[0].app.window_open_requests.is_empty());
            assert!(host.root.session.get(id).unwrap().info.pages.len() > pages, "the held command reaches the child document");
        }

        #[test]
        fn closing_a_child_waits_for_a_command_queued_behind_a_dialog() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let view = &host.root.views[0];
            let (id, key) = (view.id, view.view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let pages = host.root.session.get(id).unwrap().info.pages.len();
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert!(child.execute(&ctx, "export.text"));
                assert!(child.modal_open());
                child.open_commands.push_back((id, crate::state::OpenCommand::new("page.insert_blank")));
            }));

            let child = &mut host.windows[0].app;
            child.window_close_ready = true;
            child.set_option(&ctx, "dialog", "none").unwrap();
            host.recheck_closes(&ctx);
            assert!(!host.windows[0].app.window_close_ready, "the queued command still needs its window");
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| child.resume_open_commands(&ctx)));
            assert!(host.windows[0].app.open_commands.is_empty());
            assert!(host.root.session.get(id).unwrap().info.pages.len() > pages, "the queued command runs after the dialog closes");
        }

        #[test]
        fn equally_named_attachment_comments_keep_their_own_documents() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let parent = host.root.views[0].id;
            // Both PDFs are generated here; equal file names must not alias their sources.
            for pages in [1, 2] {
                let bytes = host.root.session.create_blank(300.0, 400.0, pages).unwrap();
                let shape = pdfcraft_engine::Shape::Attachment {
                    at: [20.0, 20.0],
                    icon: pdfcraft_engine::AttachIcon::PushPin,
                    file: "report.pdf".into(),
                    data: bytes.as_ref().clone(),
                };
                let style = pdfcraft_engine::Style::default_for(&shape);
                host.root
                    .session
                    .apply(
                        parent,
                        pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
                            page: 0,
                            shape,
                            style,
                            contents: String::new(),
                            author: String::new(),
                        }),
                    )
                    .unwrap();
            }
            let source = pdfcraft_render::AttachmentSource::Annotation { page: 0, index: 1 };
            let index = host.root.session.get(parent).unwrap().info.attachments.iter().position(|attachment| attachment.source == source).unwrap();
            host.root.attachment_action(&ctx, parent, index, true);
            host.route_opens(&ctx);
            let document = host.root.session.get(parent).unwrap();
            let origin = (parent, document.attachment_identity(&document.info.attachments[index]));
            let view = host.root.views.iter().find(|view| view.from_attachment.as_ref() == Some(&origin)).unwrap();
            let (id, key) = (view.id, view.view_key());
            assert!(host.root.session.get(id).unwrap().info.pages.len() > 1, "the second attachment's PDF opens");
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let other = host.root.session.get(parent).unwrap().info.attachments.iter().position(|attachment| attachment.source != source).unwrap();
            host.root.attachment_action(&ctx, parent, other, true);
            host.route_opens(&ctx);
            let first = host.root.views.last().unwrap().id;
            assert_ne!(first, id, "the other same-named attachment gets its own document");
            assert!(host.root.session.get(first).unwrap().info.pages.len() < host.root.session.get(id).unwrap().info.pages.len());
            let count = host.root.session.docs().len();
            host.root.attachment_action(&ctx, parent, index, true);
            host.route_opens(&ctx);
            assert_eq!(host.root.session.docs().len(), count);
            assert!(host.windows[0].focus_requested);
            assert_eq!(host.windows[0].app.views[0].id, id);
            host.root.session.apply(first, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.session.apply(parent, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
            let document = host.root.session.get(parent).unwrap();
            assert_eq!(document.attachment_identity(&document.info.attachments[0]), origin.1, "the remaining annotation keeps its identity");
            host.windows[0].focus_requested = false;
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            assert!(host.windows[0].focus_requested, "the shifted attachment must return to its own window, not the deleted annotation's live view");
            assert_eq!(host.root.session.docs().len(), count);
            assert!(host.root.session.get(first).unwrap().dirty, "the removed attachment's open document keeps its edits");
            host.root.session.apply(parent, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
            assert!(host.root.session.get(parent).unwrap().info.attachments.is_empty());
            host.root.session.undo(parent).unwrap();
            let document = host.root.session.get(parent).unwrap();
            assert!(!document.info.attachments.is_empty(), "undo restores the last deleted attachment to the inspection");
            assert_eq!(document.attachment_identity(&document.info.attachments[0]), origin.1);
            host.root.session.redo(parent).unwrap();
            assert!(host.root.session.get(parent).unwrap().info.attachments.is_empty(), "redo removes the restored attachment again");
            host.root.session.undo(parent).unwrap();
            host.windows[0].focus_requested = false;
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            assert!(host.windows[0].focus_requested, "undo returns the restored attachment to its live window");
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            let bytes = host.root.session.get(parent).unwrap().bytes.clone();
            host.root.session.reload(parent, bytes).unwrap();
            let document = host.root.session.get(parent).unwrap();
            assert_ne!(
                document.attachment_identity(&document.info.attachments[0]),
                origin.1,
                "a reloaded file may reuse object numbers for other attachments"
            );
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            assert!(host.root.session.docs().len() > count);
            assert!(host.root.session.get(id).unwrap().dirty);
        }

        #[test]
        fn a_portfolio_focuses_an_already_open_initial_attachment_only_once() {
            for (managed, detached) in [(false, false), (true, false), (true, true)] {
                let ctx = egui::Context::default();
                let mut host = NativeWindows::new(app());
                host.root.managed_windows = managed;
                let parent = host.root.views[0].id;
                let bytes = host.root.session.get(parent).unwrap().saved_bytes().as_ref().clone();
                let name = "initial.pdf".to_string();
                host.root
                    .session
                    .apply(parent, pdfcraft_engine::Edit::AddAttachment { name: name.clone(), bytes, description: None, mime: None })
                    .unwrap();
                host.root.attachment_action(&ctx, parent, 0, true);
                host.route_opens(&ctx);
                let (index, child) = host.root.active_ids().unwrap();
                assert_eq!(host.root.views[index].from_attachment.as_ref().unwrap().0, parent);
                if detached {
                    assert!(host.root.request_detach_tab(host.root.views[index].view_key(), None));
                    host.collect(&ctx);
                    host.windows[0].focus_requested = false;
                }

                host.root.active = Some(0);
                host.root.portfolio_initial = Some((parent, name));
                host.root.present_portfolios(&ctx);
                host.route_opens(&ctx);
                if detached {
                    assert!(host.windows[0].focus_requested);
                    host.windows[0].focus_requested = false;
                } else {
                    assert_eq!(host.root.active_ids().unwrap().1, child);
                }

                host.root.active = Some(0);
                host.root.present_portfolios(&ctx);
                host.route_opens(&ctx);
                assert_eq!(host.root.active_ids().unwrap().1, parent);
                assert!(!host.windows.iter().any(|window| window.focus_requested));
            }
        }

        #[test]
        fn reopening_a_detached_attachment_keeps_its_live_edits() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let parent = host.root.views[0].id;
            let bytes = host.root.session.get(parent).unwrap().saved_bytes().as_ref().clone();
            host.root
                .session
                .apply(
                    parent,
                    pdfcraft_engine::Edit::AddAttachment {
                        name: "embedded.pdf".into(),
                        bytes: bytes.clone(),
                        description: None,
                        mime: Some("application/pdf".into()),
                    },
                )
                .unwrap();
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            let view = host.root.views.iter().find(|view| view.from_attachment.as_ref().is_some_and(|origin| origin.0 == parent)).unwrap();
            let id = view.id;
            let original = host.root.tab_with_key(view.view_key()).unwrap();
            host.root.active = Some(original);
            host.root.split_tab(&ctx, original, false);
            assert_eq!(host.root.views.iter().filter(|view| view.id == id).count(), 2);
            host.root.close_tab(original);
            let remaining = host.root.views.iter().position(|view| view.id == id).unwrap();
            // A split view can outlive its original, then rebuild after an edit or reload.
            host.root.views[remaining].document_replaced(&ctx, &host.root.session.get(id).unwrap().info);
            let key = host.root.views[remaining].view_key();
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let count = host.root.session.docs().len();
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            assert_eq!(host.root.session.docs().len(), count, "the embedded bytes must not create another copy");
            assert!(host.windows[0].focus_requested);
            assert_eq!(host.windows[0].app.views[0].id, id);
            assert!(host.root.session.get(id).unwrap().dirty, "the owning document retains its edits");

            host.windows[0].focus_requested = false;
            let source = host.root.session.get(parent).unwrap().info.attachments[0].source.clone();
            let destination = pdfcraft_render::RemoteDestination::Page { page: 1, view: pdfcraft_render::DestView::Top };
            host.root.open_embedded_link(&ctx, parent, source, destination);
            host.route_opens(&ctx);
            assert!(host.windows[0].focus_requested, "GoToE raises the same detached window");
            assert_eq!(host.windows[0].app.views[0].current(), 1);
            assert_eq!(host.root.session.docs().len(), count);
            assert!(host.root.session.get(id).unwrap().dirty);

            // The same PDF attached to a page under the same name is a distinct attachment.
            let shape = pdfcraft_engine::Shape::Attachment {
                at: [20.0, 20.0],
                icon: pdfcraft_engine::AttachIcon::PushPin,
                file: "embedded.pdf".into(),
                data: bytes,
            };
            let style = pdfcraft_engine::Style::default_for(&shape);
            let annotation = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: String::new(), author: String::new() };
            host.root.session.apply(parent, pdfcraft_engine::Edit::AddAnnotation(annotation)).unwrap();
            let attachments = &host.root.session.get(parent).unwrap().info.attachments;
            let page = attachments.iter().position(|a| matches!(a.source, pdfcraft_render::AttachmentSource::Annotation { .. })).unwrap();
            let document = attachments.iter().position(|a| matches!(a.source, pdfcraft_render::AttachmentSource::Document { .. })).unwrap();
            assert_eq!(attachments[page].name, attachments[document].name);
            host.windows[0].focus_requested = false;
            host.root.attachment_action(&ctx, parent, page, true);
            host.route_opens(&ctx);
            assert_eq!(host.root.session.docs().len(), count + 1);
            assert!(!host.windows[0].focus_requested);
            let other = host.root.active_ids().unwrap().1;
            assert_ne!(id, other);
            assert!(!host.root.session.get(other).unwrap().dirty);
            host.root.attachment_action(&ctx, parent, document, true);
            host.route_opens(&ctx);
            assert!(host.windows[0].focus_requested);
            assert_eq!(host.root.session.docs().len(), count + 1);
            assert!(host.root.session.get(id).unwrap().dirty);
        }

        #[test]
        fn reopening_a_direct_spec_attachment_after_parent_edits_keeps_its_live_window() {
            use pdfcraft_cos::{Dict, Object, PdfString, Stream};

            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let parent = host.root.views[0].id;
            let bytes = host.root.session.get(parent).unwrap().bytes.clone();
            // An original synthetic PDF: the app's blank PDF, embedded through a direct
            // file specification in /Names /EmbeddedFiles (ISO 32000-2 sections 7.7.4, 7.11).
            let mut pdf = pdfcraft_cos::Document::open(bytes.clone()).unwrap();
            let file = pdf.add(Object::Stream(Stream::from_raw(Dict::new(), bytes.as_ref().clone())));
            let mut embedded = Dict::new();
            embedded.set(b"F".to_vec(), Object::Ref(file));
            let mut spec = Dict::new();
            spec.set(b"Type".to_vec(), Object::name("Filespec"));
            spec.set(b"F".to_vec(), Object::String(PdfString::text("embedded.pdf")));
            spec.set(b"EF".to_vec(), Object::Dict(embedded));
            let mut tree = Dict::new();
            tree.set(b"Names".to_vec(), Object::Array(vec![Object::String(PdfString::text("embedded.pdf")), Object::Dict(spec)]));
            let mut names = Dict::new();
            names.set(b"EmbeddedFiles".to_vec(), Object::Dict(tree));
            pdf.update_dict(pdf.root().unwrap(), |catalog| catalog.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
            let bytes = std::sync::Arc::new(pdfcraft_cos::write_full(&pdf, &Default::default()).unwrap());
            host.root.session.reload(parent, bytes).unwrap();
            assert!(host.root.session.get(parent).unwrap().info.attachments[0].object.is_none());
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            let view = host.root.views.iter().find(|view| view.from_attachment.as_ref().is_some_and(|origin| origin.0 == parent)).unwrap();
            let (id, key) = (view.id, view.view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.session.apply(parent, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            let count = host.root.session.docs().len();
            host.windows[0].focus_requested = false;
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            assert_eq!(host.root.session.docs().len(), count, "a parent edit must not open another copy of a direct-spec attachment");
            assert!(host.windows[0].focus_requested);
            assert_eq!(host.windows[0].app.views[0].id, id);
            assert!(host.root.session.get(id).unwrap().dirty, "reopening retains the attachment's live edits");
        }

        #[test]
        fn direct_attachment_comments_keep_their_live_window_after_edits_and_index_shifts() {
            use pdfcraft_cos::{Dict, Object, PdfString, Stream};

            fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dict {
                let mut out = Dict::new();
                for (key, value) in entries {
                    out.set(key.as_bytes().to_vec(), value);
                }
                out
            }

            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let parent = host.root.views[0].id;
            // Original synthetic PDFs from the app's blank-page generator, embedded in
            // direct file-attachment annotations (ISO 32000-2 section 12.5.6.15).
            let mut pdf = pdfcraft_cos::Document::open(host.root.session.get(parent).unwrap().bytes.clone()).unwrap();
            let annotations = (1..=2)
                .map(|pages| {
                    let bytes = host.root.session.create_blank(300.0, 400.0, pages).unwrap();
                    let file = pdf.add(Object::Stream(Stream::from_raw(dict([("Type", Object::name("EmbeddedFile"))]), bytes.as_ref().clone())));
                    let spec = dict([
                        ("Type", Object::name("Filespec")),
                        ("F", Object::String(PdfString::text("same.pdf"))),
                        ("EF", Object::Dict(dict([("F", Object::Ref(file))]))),
                    ]);
                    Object::Dict(dict([
                        ("Type", Object::name("Annot")),
                        ("Subtype", Object::name("FileAttachment")),
                        ("Rect", Object::Array([10, 10, 30, 30].map(Object::Int).to_vec())),
                        ("FS", Object::Dict(spec)),
                    ]))
                })
                .collect();
            let pages = pdf.get(pdf.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
            let page = pdf.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap()[0].as_ref().unwrap();
            pdf.update_dict(page, |page| page.set(b"Annots".to_vec(), Object::Array(annotations))).unwrap();
            host.root.session.reload(parent, std::sync::Arc::new(pdfcraft_cos::write_full(&pdf, &Default::default()).unwrap())).unwrap();
            assert!(host.root.session.get(parent).unwrap().info.attachments.iter().all(|attachment| attachment.object.is_none()));
            host.root.attachment_action(&ctx, parent, 1, true);
            host.route_opens(&ctx);
            let view = host.root.views.iter().find(|view| view.from_attachment.as_ref().is_some_and(|origin| origin.0 == parent)).unwrap();
            let (id, key) = (view.id, view.view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.session.apply(parent, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            let first = host.root.active_ids().unwrap().1;
            assert_ne!(first, id, "same-named direct annotations with different embedded files must stay distinct");
            assert!(host.root.session.get(first).unwrap().info.pages.len() < host.root.session.get(id).unwrap().info.pages.len());
            let count = host.root.session.docs().len();
            for step in 0..3 {
                let index = if step == 0 { 1 } else { 0 };
                if step == 1 {
                    host.root.session.apply(parent, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
                } else if step == 2 {
                    host.root
                        .session
                        .apply(parent, pdfcraft_engine::Edit::SetAnnotationContents { page: 0, index: 0, text: "Updated note".into() })
                        .unwrap();
                    assert!(host.root.session.get(parent).unwrap().info.attachments[0].object.is_some(), "editing promotes the direct annotation");
                }
                host.windows[0].focus_requested = false;
                host.root.attachment_action(&ctx, parent, index, true);
                host.route_opens(&ctx);
                assert_eq!(host.root.session.docs().len(), count, "reopening after edit {step} must not create another copy");
                assert!(host.windows[0].focus_requested, "reopening after edit {step} returns to the owning window");
                assert_eq!(host.windows[0].app.views[0].id, id);
                assert!(host.root.session.get(id).unwrap().dirty, "the attachment retains its live edits");
            }
        }

        fn shared_attachment_stream_fixture(session: &pdfcraft_engine::Session, parent: pdfcraft_engine::DocId) -> std::sync::Arc<Vec<u8>> {
            use pdfcraft_cos::{Dict, Object, PdfString, Stream};

            fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dict {
                let mut out = Dict::new();
                for (key, value) in entries {
                    out.set(key.as_bytes().to_vec(), value);
                }
                out
            }

            // Original synthetic fixture: two identical direct annotation dictionaries
            // owning the SAME embedded PDF stream, rather than two copies of that stream.
            let mut pdf = pdfcraft_cos::Document::open(session.get(parent).unwrap().bytes.clone()).unwrap();
            let bytes = session.create_blank(300.0, 400.0, 1).unwrap();
            let file = pdf.add(Object::Stream(Stream::from_raw(dict([("Type", Object::name("EmbeddedFile"))]), bytes.as_ref().clone())));
            let annotation = Object::Dict(dict([
                ("Type", Object::name("Annot")),
                ("Subtype", Object::name("FileAttachment")),
                ("Rect", Object::Array([10, 10, 30, 30].map(Object::Int).to_vec())),
                (
                    "FS",
                    Object::Dict(dict([
                        ("Type", Object::name("Filespec")),
                        ("F", Object::String(PdfString::text("same.pdf"))),
                        ("EF", Object::Dict(dict([("F", Object::Ref(file))]))),
                    ])),
                ),
            ]));
            let pages = pdf.get(pdf.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
            let page = pdf.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap()[0].as_ref().unwrap();
            pdf.update_dict(page, |page| page.set(b"Annots".to_vec(), Object::Array(vec![annotation.clone(), annotation]))).unwrap();
            std::sync::Arc::new(pdfcraft_cos::write_full(&pdf, &Default::default()).unwrap())
        }

        fn open_and_edit_shared_stream_attachments(
            host: &mut NativeWindows,
            ctx: &egui::Context,
            parent: pdfcraft_engine::DocId,
        ) -> (pdfcraft_engine::DocId, pdfcraft_engine::DocId) {
            host.root.attachment_action(ctx, parent, 0, true);
            host.route_opens(ctx);
            let first = host.root.active_ids().unwrap().1;
            host.root.attachment_action(ctx, parent, 1, true);
            host.route_opens(ctx);
            let second = host.root.active_ids().unwrap().1;
            assert_ne!(first, second, "identical direct annotations must open independent documents");
            let key = host.root.views.iter().find(|view| view.id == second).unwrap().view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(ctx);
            for (id, degrees) in [(first, 90), (second, 180)] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees }).unwrap();
            }
            assert_ne!(
                host.root.session.get(first).unwrap().info.pages[0].rotation,
                host.root.session.get(second).unwrap().info.pages[0].rotation,
                "the two live attachments retain independent edits"
            );
            (first, second)
        }

        #[test]
        fn direct_attachment_comments_sharing_a_stream_keep_separate_live_documents() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let parent = host.root.views[0].id;
            let original = shared_attachment_stream_fixture(&host.root.session, parent);
            host.root.session.reload(parent, original.clone()).unwrap();
            let identities = {
                let doc = host.root.session.get(parent).unwrap();
                assert!(doc.info.attachments.iter().all(|attachment| attachment.object.is_none()));
                doc.info.attachments.iter().map(|attachment| doc.attachment_identity(attachment)).collect::<Vec<_>>()
            };
            assert!(!identities[0].matches(&identities[1]), "the owning annotations, not their common stream, identify attachments");
            assert!(!host.root.session.get(parent).unwrap().dirty, "identity lookups must leave an opened document clean");
            assert_eq!(host.root.session.save_bytes(parent).unwrap(), original, "identity lookups must not rewrite an untouched file");
            assert!(host.root.session.apply(parent, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: identities.len() }).is_err());
            assert!(!host.root.session.get(parent).unwrap().dirty, "a failed edit must not retain its tentative promotion");
            assert_eq!(host.root.session.save_bytes(parent).unwrap(), original, "a failed edit leaves the original saved bytes intact");
            let (first, second) = open_and_edit_shared_stream_attachments(&mut host, &ctx, parent);
            host.root.session.apply(parent, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            let objects = host.root.session.get(parent).unwrap().info.attachments.iter().map(|a| a.object).collect::<Vec<_>>();
            assert!(objects.iter().all(Option::is_some));
            assert_ne!(objects[0], objects[1], "promotion reserves one object for each annotation");
            host.root.session.undo(parent).unwrap();
            assert!(!host.root.session.get(parent).unwrap().dirty, "undo to the original direct graph must be clean");
            assert_eq!(host.root.session.save_bytes(parent).unwrap(), original, "undo must retain the original saved bytes");
            {
                let doc = host.root.session.get(parent).unwrap();
                assert!(doc.info.attachments.iter().all(|a| a.object.is_none()));
                for (attachment, identity) in doc.info.attachments.iter().zip(&identities) {
                    assert!(doc.attachment_identity(attachment).matches(identity), "undo preserves each attachment's identity");
                }
            }
            host.root.session.redo(parent).unwrap();
            host.root.session.apply(parent, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
            {
                let doc = host.root.session.get(parent).unwrap();
                assert_eq!(doc.info.attachments.len(), 1);
                assert_eq!(doc.info.attachments[0].object, objects[1], "deleting a sibling preserves the surviving indirect object");
                assert!(doc.attachment_identity(&doc.info.attachments[0]).matches(&identities[1]));
            }
            // Undo must also restore the attachment cache when its previous list was empty.
            host.root.session.apply(parent, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
            assert!(host.root.session.get(parent).unwrap().info.attachments.is_empty());
            host.root.session.undo(parent).unwrap();
            host.root.session.apply(parent, pdfcraft_engine::Edit::SetAnnotationContents { page: 0, index: 0, text: "Updated note".into() }).unwrap();
            let saved = host.root.session.save_bytes(parent).unwrap();
            host.root.session.mark_saved(parent, saved, None).unwrap();
            let doc = host.root.session.get(parent).unwrap();
            assert!(!doc.dirty);
            assert_eq!(doc.info.attachments[0].object, objects[1], "incremental save preserves the indirect object");
            assert!(doc.attachment_identity(&doc.info.attachments[0]).matches(&identities[1]));
            let count = host.root.session.docs().len();
            host.windows[0].focus_requested = false;
            host.root.attachment_action(&ctx, parent, 0, true);
            host.route_opens(&ctx);
            assert_eq!(host.root.session.docs().len(), count, "reopening after index shifts, promotion and save reuses the live document");
            assert!(host.windows[0].focus_requested);
            assert_eq!(host.windows[0].app.views[0].id, second);
            assert!(host.root.session.get(first).unwrap().dirty);
            assert!(host.root.session.get(second).unwrap().dirty);
        }

        fn sparse_attachment_rewrite_fixture(session: &pdfcraft_engine::Session, parent: pdfcraft_engine::DocId) -> std::sync::Arc<Vec<u8>> {
            use pdfcraft_cos::{Dict, Object, PdfString, Stream};

            fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dict {
                let mut out = Dict::new();
                for (key, value) in entries {
                    out.set(key.as_bytes().to_vec(), value);
                }
                out
            }

            // Original generated PDFs; unreachable objects force a real renumbering on
            // Full Save instead of accidentally exercising an unchanged object namespace.
            let mut pdf = pdfcraft_cos::Document::open(session.get(parent).unwrap().bytes.clone()).unwrap();
            for _ in 0..64 {
                pdf.add(Object::Null);
            }
            let mut annotations = Vec::new();
            for pages in 1..=3 {
                let bytes = session.create_blank(300.0, 400.0, pages).unwrap();
                let file = pdf.add(Object::Stream(Stream::from_raw(dict([("Type", Object::name("EmbeddedFile"))]), bytes.as_ref().clone())));
                let spec = pdf.add(Object::Dict(dict([
                    ("Type", Object::name("Filespec")),
                    ("F", Object::String(PdfString::text("same.pdf"))),
                    ("EF", Object::Dict(dict([("F", Object::Ref(file))]))),
                ])));
                if pages < 3 {
                    let annotation = pdf.add(Object::Dict(dict([
                        ("Type", Object::name("Annot")),
                        ("Subtype", Object::name("FileAttachment")),
                        ("Rect", Object::Array([10, 10, 30, 30].map(Object::Int).to_vec())),
                        ("FS", Object::Ref(spec)),
                    ])));
                    annotations.push(Object::Ref(annotation));
                } else {
                    let tree = dict([("Names", Object::Array(vec![Object::String(PdfString::text("document.pdf")), Object::Ref(spec)]))]);
                    let names = dict([("EmbeddedFiles", Object::Dict(tree))]);
                    pdf.update_dict(pdf.root().unwrap(), |catalog| catalog.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
                }
            }
            let pages = pdf.get(pdf.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
            let pages = pdf.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap().clone();
            for (page, annotation) in pages.iter().zip(annotations) {
                pdf.update_dict(page.as_ref().unwrap(), |page| page.set(b"Annots".to_vec(), Object::Array(vec![annotation]))).unwrap();
            }
            // Incremental writing preserves the intentionally sparse object numbers.
            std::sync::Arc::new(pdfcraft_cos::write_incremental(&pdf, &Default::default()).unwrap())
        }

        type AttachmentOrigin = (pdfcraft_render::AttachmentSource, pdfcraft_engine::AttachmentIdentity, Option<(u32, u16)>);

        fn check_attachment_rewrite_history(
            host: &mut NativeWindows,
            ctx: &egui::Context,
            parent: pdfcraft_engine::DocId,
            origins: &[AttachmentOrigin],
            rewritten: &[(pdfcraft_render::AttachmentSource, Option<(u32, u16)>)],
            live: &[(pdfcraft_render::AttachmentSource, pdfcraft_engine::DocId)],
            count: usize,
        ) {
            for step in 0..6 {
                match step {
                    1 => {
                        host.root
                            .session
                            .apply(parent, pdfcraft_engine::Edit::SetInfo { key: "Author".into(), value: "After rewrite".into() })
                            .unwrap();
                    }
                    2 | 3 => {
                        host.root.session.undo(parent).unwrap();
                    }
                    4 | 5 => {
                        host.root.session.redo(parent).unwrap();
                    }
                    _ => {}
                }
                for (source, identity, old_object) in origins {
                    let doc = host.root.session.get(parent).unwrap();
                    let index = doc.info.attachments.iter().position(|a| a.source == *source).unwrap();
                    let attachment = &doc.info.attachments[index];
                    let expected_object =
                        if step == 3 { *old_object } else { rewritten.iter().find(|(candidate, _)| candidate == source).unwrap().1 };
                    assert_eq!(attachment.object, expected_object, "step {step}: attachment cache follows the restored COS base");
                    assert!(doc.attachment_identity(attachment).matches(identity), "step {step}: identity survives rewrite and history");
                    let id = live.iter().find(|(candidate, _)| candidate == source).unwrap().1;
                    for window in &mut host.windows {
                        window.focus_requested = false;
                    }
                    host.root.attachment_action(ctx, parent, index, true);
                    host.route_opens(ctx);
                    assert_eq!(host.root.session.docs().len(), count, "step {step}: reopening must reuse the live attachment");
                    assert!(host.windows.iter().any(|window| window.focus_requested && window.app.views.iter().any(|view| view.id == id)));
                    assert!(
                        host.windows.iter().filter(|window| window.focus_requested).all(|window| window.app.views.iter().any(|view| view.id == id))
                    );
                    assert!(host.root.session.get(id).unwrap().dirty, "step {step}: reopening retains live edits");
                }
            }
        }

        #[test]
        fn attachment_live_documents_and_pending_opens_survive_full_save_and_history() {
            use pdfcraft_render::AttachmentSource;

            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let parent = host.root.views[0].id;
            let bytes = sparse_attachment_rewrite_fixture(&host.root.session, parent);
            host.root.session.reload(parent, bytes).unwrap();
            let origins = {
                let doc = host.root.session.get(parent).unwrap();
                assert_eq!(doc.info.attachments.len(), 3);
                doc.info.attachments.iter().map(|a| (a.source.clone(), doc.attachment_identity(a), a.object)).collect::<Vec<_>>()
            };
            let mut live = Vec::new();
            for (source, identity, _) in &origins {
                if matches!(source, AttachmentSource::Document { .. }) {
                    continue;
                }
                let index = host.root.session.get(parent).unwrap().info.attachments.iter().position(|a| a.source == *source).unwrap();
                host.root.attachment_action(&ctx, parent, index, true);
                host.route_opens(&ctx);
                let view =
                    host.root.views.iter().find(|view| view.from_attachment.as_ref().is_some_and(|origin| origin.1.matches(identity))).unwrap();
                let (id, key) = (view.id, view.view_key());
                assert!(host.root.request_detach_tab(key, None));
                host.collect(&ctx);
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                live.push((source.clone(), id));
            }
            assert_ne!(live[0].1, live[1].1, "same-named annotation attachments own different live edits");
            // Metadata scopes used to leave attachment object numbers cached across undo
            // of a rewrite, even though they belonged to a different COS byte base.
            host.root.session.apply(parent, pdfcraft_engine::Edit::SetInfo { key: "Title".into(), value: "Before rewrite".into() }).unwrap();
            let index = host
                .root
                .session
                .get(parent)
                .unwrap()
                .info
                .attachments
                .iter()
                .position(|a| matches!(a.source, AttachmentSource::Document { .. }))
                .unwrap();
            host.root.attachment_action(&ctx, parent, index, true);
            assert!(!host.root.window_open_requests.is_empty(), "the document attachment is pending across Full Save");
            let bytes = host.root.session.save_full_bytes(parent).unwrap();
            host.root.session.mark_saved(parent, bytes, None).unwrap();
            let rewritten = host.root.session.get(parent).unwrap().info.attachments.iter().map(|a| (a.source.clone(), a.object)).collect::<Vec<_>>();
            for (source, _, object) in &origins {
                let new_object = rewritten.iter().find(|(candidate, _)| candidate == source).unwrap().1;
                assert_ne!(*object, new_object, "the fixture must renumber each annotation and document Filespec");
            }
            host.route_opens(&ctx);
            let view = host
                .root
                .views
                .iter()
                .find(|view| {
                    view.from_attachment.as_ref().is_some_and(|origin| {
                        origins.iter().any(|(source, identity, _)| matches!(source, AttachmentSource::Document { .. }) && origin.1.matches(identity))
                    })
                })
                .unwrap();
            let (id, key) = (view.id, view.view_key());
            let source = origins.iter().find(|(source, _, _)| matches!(source, AttachmentSource::Document { .. })).unwrap().0.clone();
            assert!(
                live.iter().all(|(_, annotation)| host.root.session.get(id).unwrap().info.pages.len()
                    > host.root.session.get(*annotation).unwrap().info.pages.len())
            );
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            live.push((source, id));
            let count = host.root.session.docs().len();
            check_attachment_rewrite_history(&mut host, &ctx, parent, &origins, &rewritten, &live, count);
            // Delete the first annotation's page. The surviving annotation moves into
            // its old source slot, and inspection rewrites bytes BEFORE mark_saved.
            let survivor_source = AttachmentSource::Annotation { page: 1, index: 0 };
            let survivor = live.iter().find(|(source, _)| *source == survivor_source).unwrap().1;
            let survivor_identity = &origins.iter().find(|(source, _, _)| *source == survivor_source).unwrap().1;
            let survivor_object = rewritten.iter().find(|(source, _)| *source == survivor_source).unwrap().1;
            host.root.session.apply(parent, pdfcraft_engine::Edit::DeletePages { pages: vec![0] }).unwrap();
            {
                let doc = host.root.session.get(parent).unwrap();
                let displayed = pdfcraft_render::inspect(doc.bytes.clone(), None).unwrap();
                assert!(
                    doc.info.attachments.iter().any(|attachment| displayed
                        .attachments
                        .iter()
                        .any(|shown| { shown.source == attachment.source && shown.object != attachment.object })),
                    "the temporary serialized view must really use another object namespace"
                );
            }
            for step in 0..4 {
                match step {
                    1 => {
                        host.root.session.undo(parent).unwrap();
                    }
                    2 => {
                        host.root.session.redo(parent).unwrap();
                    }
                    3 => {
                        let bytes = host.root.session.save_bytes(parent).unwrap();
                        host.root.session.mark_saved(parent, bytes, None).unwrap();
                    }
                    _ => {}
                }
                let source = if step == 1 { survivor_source.clone() } else { AttachmentSource::Annotation { page: 0, index: 0 } };
                let doc = host.root.session.get(parent).unwrap();
                let index = doc.info.attachments.iter().position(|a| a.source == source).unwrap();
                let attachment = &doc.info.attachments[index];
                if step != 3 {
                    assert_eq!(attachment.object, survivor_object, "step {step}: cached attachment references stay in the edit-COS namespace");
                }
                assert!(
                    doc.attachment_identity(attachment).matches(survivor_identity),
                    "step {step}: deleting a page must not alias its orphaned live attachment"
                );
                for window in &mut host.windows {
                    window.focus_requested = false;
                }
                host.root.attachment_action(&ctx, parent, index, true);
                host.route_opens(&ctx);
                assert_eq!(host.root.session.docs().len(), count, "step {step}: reopen the surviving live attachment without duplicating it");
                assert!(host.windows.iter().any(|window| window.focus_requested && window.app.views.iter().any(|view| view.id == survivor)));
                assert!(
                    host.windows.iter().filter(|window| window.focus_requested).all(|window| window.app.views.iter().any(|view| view.id == survivor))
                );
                assert!(host.root.session.get(survivor).unwrap().dirty);
                // The document-level Filespec is also renumbered by the temporary rewrite.
                let doc = host.root.session.get(parent).unwrap();
                let index = doc.info.attachments.iter().position(|a| matches!(a.source, AttachmentSource::Document { .. })).unwrap();
                let identity = &origins.iter().find(|(source, _, _)| matches!(source, AttachmentSource::Document { .. })).unwrap().1;
                assert!(doc.attachment_identity(&doc.info.attachments[index]).matches(identity));
                for window in &mut host.windows {
                    window.focus_requested = false;
                }
                host.root.attachment_action(&ctx, parent, index, true);
                host.route_opens(&ctx);
                assert_eq!(host.root.session.docs().len(), count);
                assert!(host.windows.iter().any(|window| window.focus_requested && window.app.views.iter().any(|view| view.id == id)));
            }
        }

        #[test]
        fn restoring_a_combined_session_keeps_window_local_groups_distinct() {
            let ctx = egui::Context::default();
            let directory = tempfile::tempdir().unwrap();
            let mut root = PdfCraftApp::for_unit_tests();
            root.reopen_last_session = true;
            let bytes = root.session.create_blank(300.0, 400.0, 1).unwrap();
            for name in ["one.pdf", "two.pdf", "child.pdf"] {
                let path = directory.path().join(name);
                std::fs::write(&path, bytes.as_slice()).unwrap();
                root.open_bytes(&ctx, name, Some(path.to_string_lossy().into_owned()), bytes.as_ref().clone()).unwrap();
            }
            let mut host = NativeWindows::new(root);
            assert!(host.root.request_detach_tab(host.root.views[2].view_key(), None));
            host.collect(&ctx);
            let group = host.root.create_tab_group("Main".into(), crate::TabGroupColor::Red);
            host.root.add_tab_to_group(0, group);
            host.root.add_tab_to_group(1, group);
            let child = &mut host.windows[0].app;
            let other = child.create_tab_group("Detached".into(), crate::TabGroupColor::Blue);
            assert_eq!(group, other, "both windows allocated the same local ID");
            child.add_tab_to_group(0, other);

            let settings = host.combined_settings();
            let jobs = std::sync::Arc::new(craft::host::ManualJobs::new());
            let services = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).jobs(jobs.clone()).build());
            let mut restored = PdfCraftApp::for_unit_tests_on(services);
            restored.apply_settings(&settings);
            restored.reopen_last_files(&[]);
            jobs.run_all();
            restored.poll_pending_opens(&ctx);
            assert_eq!(restored.views.len(), 3);
            let main = restored.group_for_tab(0).unwrap();
            let detached = restored.group_for_tab(2).unwrap();
            assert_eq!(main.title, "Main");
            assert_eq!(restored.views[1].group, Some(main.id));
            assert_eq!(detached.title, "Detached");
            assert_ne!(main.id, detached.id);
        }

        #[test]
        fn detached_last_views_survive_closing_without_session_reopen() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            host.root.reopen_last_session = false;
            host.root.restore_last_view = true;
            host.root.always_default_view = false;
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("view.pdf").to_string_lossy().into_owned();
            let bytes = host.root.session.get(host.root.views[0].id).unwrap().saved_bytes().as_ref().clone();
            std::fs::write(&path, &bytes).unwrap();
            host.root.open_bytes(&ctx, "view.pdf", Some(path.clone()), bytes.clone()).unwrap();
            let key = host.root.views.last().unwrap().view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let view = &mut host.windows[0].app.views[0];
            view.go_to_page(1);
            view.view.zoom = 2.25;
            view.view.fit = crate::canvas::Fit::None;
            let expected = (view.current(), view.view.zoom, view.view.fit);
            let snapshot = host.combined_settings();
            assert!(snapshot.session.last_session.is_none());
            let saved: serde_json::Value = serde_json::from_str(snapshot.layout.last_views.as_deref().unwrap()).unwrap();
            let record = saved.as_array().unwrap().iter().find(|entry| entry["path"].as_str() == Some(path.as_str())).unwrap();
            assert_eq!(record["page"].as_u64(), Some(expected.0 as u64));
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| child.close_tab(0)));
            host.windows.clear();
            host.root.open_bytes(&ctx, "view.pdf", Some(path), bytes).unwrap();
            let reopened = host.root.views.last().unwrap();
            assert_eq!((reopened.current(), reopened.view.zoom, reopened.view.fit), expected);
        }

        #[test]
        fn explicit_focus_events_win_over_stale_root_and_child_reports() {
            use eframe::App as _;
            for stale_root in [false, true] {
                for stale_latest in [false, true] {
                    let ctx = egui::Context::default();
                    PdfCraftApp::install_runtime(&ctx);
                    let mut host = NativeWindows::new(app());
                    for _ in 0..2 {
                        let key = host.root.views[0].view_key();
                        assert!(host.root.request_detach_tab(key, None));
                        host.collect(&ctx);
                    }
                    let ids = [host.windows[0].app.views[0].id, host.windows[1].app.views[0].id];
                    let root_id = host.root.views[0].id;
                    let viewports = [ViewportId::from_hash_of("earlier-focus"), ViewportId::from_hash_of("latest-focus")];
                    let mut input = egui::RawInput::default();
                    input.viewports.entry(ViewportId::ROOT).or_default().focused = Some(stale_root);
                    for (window, viewport) in host.windows.iter_mut().zip(viewports) {
                        window.viewport = Some(viewport);
                        input.viewports.entry(viewport).or_default().focused = Some(true);
                    }
                    input.viewports.get_mut(&viewports[1]).unwrap().focused = Some(stale_latest);
                    for id in ids.into_iter().chain([root_id]) {
                        host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                    }
                    input.viewport_id = viewports[1];
                    input.events.push(Event::WindowFocused(true));
                    host.raw_input_hook(&ctx, &mut input);
                    input.viewport_id = ViewportId::ROOT;
                    input.events.clear();
                    host.raw_input_hook(&ctx, &mut input);
                    assert!(craft::ui::runtime::commands::fire(&ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Automation));
                    host.raw_input_hook(&ctx, &mut input);
                    assert!(host.root.session.get(ids[0]).unwrap().dirty);
                    assert!(!host.root.session.get(ids[1]).unwrap().dirty, "Undo belongs to the most recently focused window");
                    assert!(host.root.session.get(root_id).unwrap().dirty);
                    // A later explicit root transition must also win over the same stale snapshot.
                    input.events.push(Event::WindowFocused(true));
                    host.raw_input_hook(&ctx, &mut input);
                    input.events.clear();
                    assert!(craft::ui::runtime::commands::fire(&ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Automation));
                    host.raw_input_hook(&ctx, &mut input);
                    assert!(!host.root.session.get(root_id).unwrap().dirty);
                    assert!(host.root.session.get(ids[0]).unwrap().dirty);
                }
            }
        }

        #[test]
        fn detaching_a_background_document_keeps_home_selected() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            host.root.active = None;
            let key = host.root.views[0].view_key();
            let kept = host.root.views[1].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            assert!(host.root.active.is_none(), "moving a background tab must not navigate away from Home");
            assert!(host.root.tab_with_key(kept).is_some());
            assert!(host.windows[0].app.tab_with_key(key).is_some());
        }

        #[test]
        fn moving_a_tab_keeps_the_live_document_history_and_view() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.views[0].go_to_page(1);
            host.root.views[0].view.zoom = 2.25;
            host.root.views[0].view.fit = crate::canvas::Fit::None;
            host.root.views[0].pinned = true;
            let before = (host.root.views[0].current(), host.root.views[0].view.zoom, host.root.views[0].view.fit);
            host.root.recovered_paths.insert(id);
            host.root.placed_signatures.insert(id);
            let zone = b"[ZoneTransfer]\r\nZoneId=3\r\n".to_vec();
            host.root.attachment_zones.insert(id, zone.clone());
            host.root.attachment_tabs.insert(id);
            let bytes = host.root.session.get(id).unwrap().bytes.clone();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            assert!(!host.root.views.iter().any(|view| view.id == id));
            assert_eq!(host.root.views.len(), 2);
            assert_eq!(host.windows.len(), 1);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                let doc = child.session.get(id).unwrap();
                assert!(std::sync::Arc::ptr_eq(&bytes, &doc.bytes));
                assert!(doc.dirty);
                assert_eq!(child.views[0].view_key(), key);
                assert_eq!((child.views[0].current(), child.views[0].view.zoom, child.views[0].view.fit), before);
                assert!(child.views[0].pinned);
                assert!(child.recovered_paths.contains(&id));
                assert!(child.placed_signatures.contains(&id));
                assert_eq!(child.attachment_zone(id), Some(zone.as_slice()));
                assert!(child.attachment_tabs.contains(&id));
                child.session.undo(id).unwrap();
                assert!(!child.session.get(id).unwrap().dirty);
                child.session.redo(id).unwrap();
                assert!(child.session.get(id).unwrap().dirty);
            }));
            assert!(host.root.session.get(id).is_some());
            assert!(host.root.attachment_zone(id).is_none());
            assert!(!host.root.attachment_tabs.contains(&id));
        }

        #[test]
        fn application_quit_reaches_a_dirty_detached_document_and_cancel_stops_other_windows() {
            for dirty_root in [false, true] {
                let ctx = egui::Context::default();
                let mut host = NativeWindows::new(app());
                let child_id = host.root.views[0].id;
                let key = host.root.views[0].view_key();
                assert!(host.root.request_detach_tab(key, None));
                host.collect(&ctx);
                let root_id = host.root.views[0].id;
                host.root.session.apply(child_id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                if dirty_root {
                    host.root.session.apply(root_id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                }
                super::super::request_application_quit(&ctx);
                host.advance_application_quit(&ctx);
                host.root.run_close_path(&ctx);
                host.advance_application_quit(&ctx);
                if dirty_root {
                    assert!(host.root.quitting());
                    assert!(!host.windows[0].app.window_close_requested, "another window waits until the current guard finishes");
                    let dialog = host.root.close_guard_dialog.unwrap();
                    assert!(host.root.dialogs.cancel_by_id(&ctx, dialog));
                    host.root.close_guard_pass(&ctx);
                } else {
                    assert!(host.root.window_close_ready);
                    assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                        child.run_close_path(&ctx);
                        assert!(child.quitting(), "Quit reached the detached window's save guard");
                        let dialog = child.close_guard_dialog.unwrap();
                        assert!(child.dialogs.cancel_by_id(&ctx, dialog));
                        child.close_guard_pass(&ctx);
                    }));
                }
                host.advance_application_quit(&ctx);
                assert!(!host.quitting);
                assert!(!host.windows[0].app.window_close_ready);
                assert!(host.root.session.get(child_id).unwrap().dirty);
                assert!(host.windows[0].app.views.iter().any(|view| view.id == child_id));
                if dirty_root {
                    assert!(host.root.session.get(root_id).unwrap().dirty);
                }
            }
        }

        #[test]
        fn application_quit_waits_for_each_window_and_snapshots_the_whole_session_first() {
            let ctx = egui::Context::default();
            let mut root = PdfCraftApp::for_unit_tests();
            let bytes = root.session.create_blank(300.0, 400.0, 3).unwrap();
            for name in ["first.pdf", "second.pdf"] {
                root.open_bytes(&ctx, name, Some(format!("/tmp/{name}")), bytes.as_ref().clone()).unwrap();
            }
            root.reopen_last_session = true;
            let mut host = NativeWindows::new(root);
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            super::super::request_application_quit(&ctx);
            host.advance_application_quit(&ctx);
            let snapshot = host.closing_settings.as_ref().unwrap().session.last_session.clone();
            assert!(snapshot.as_deref().is_some_and(|session| session.contains("first.pdf") && session.contains("second.pdf")));
            assert!(!host.windows[0].app.window_close_requested);
            host.root.run_close_path(&ctx);
            host.advance_application_quit(&ctx);
            assert!(host.windows[0].app.window_close_requested);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| child.run_close_path(&ctx)));
            host.advance_application_quit(&ctx);
            assert!(host.root.window_close_ready);
            assert!(host.windows[0].app.window_close_ready);
            assert_eq!(host.closing_settings.as_ref().unwrap().session.last_session, snapshot);
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        fn native_context(backend: craft::host::target::Backend, state: craft::host::target::WindowState) -> egui::Context {
            let ctx = egui::Context::default();
            let mut shell = craft::host::target::ShellInfo::default().backend(backend);
            std::sync::Arc::make_mut(&mut shell.window).state = state;
            let spec = craft::ui::InstallSpec::new(shell, std::sync::Arc::new(craft::window::system::NoWindows));
            craft::ui::shell::embed::install(&ctx, spec, &crate::fonts::ui_fonts(crate::i18n::Lang::EN)).unwrap();
            ctx.set_embed_viewports(false);
            ctx
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        #[test]
        fn wayland_refuses_detachment_without_moving_the_tab() {
            use craft::host::target::{Backend, WindowState};
            let ctx = native_context(Backend::Wayland, WindowState::Normal);
            // Even before the first frame, command and drag entry points must both
            // refuse a move that would depend on the Wayland root repainting.
            let mut host = NativeWindows::new(app()).require_linux_windows(&ctx);
            let key = host.root.views[0].view_key();
            assert!(!host.root.request_detach_tab(key, Some(egui::pos2(1500.0, 1000.0))));
            assert!(host.root.command(&ctx, "file.detach_tab").unwrap_err().contains("Wayland"));
            host.collect(&ctx);
            assert!(host.windows.is_empty());
            assert!(host.root.tab_with_key(key).is_some());
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        #[test]
        fn x11_refuses_a_move_queued_before_the_root_entered_fullscreen() {
            use craft::host::target::{Backend, WindowState};
            let ctx = native_context(Backend::X11, WindowState::Normal);
            let mut host = NativeWindows::new(app()).require_linux_windows(&ctx);
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            let fullscreen = native_context(Backend::X11, WindowState::Fullscreen);
            host.collect(&fullscreen);
            assert!(host.windows.is_empty(), "the document stays in the source instead of an embedded window");
            assert!(host.root.tab_with_key(key).is_some());
            assert!(!host.root.request_detach_tab(key, None));
            assert!(host.root.command(&fullscreen, "file.detach_tab").unwrap_err().contains("full screen"));
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        #[test]
        fn x11_command_detach_places_the_new_window_near_its_source_viewport() {
            use craft::host::target::{Backend, WindowState};
            let ctx = native_context(Backend::X11, WindowState::Normal);
            let mut host = NativeWindows::new(app()).require_linux_windows(&ctx);
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);

            let child = ViewportId::from_hash_of("child window");
            host.windows[0].viewport = Some(child);
            let mut raw = egui::RawInput::default();
            let root_origin = egui::pos2(10.0, 20.0);
            let child_origin = egui::pos2(1600.0, 40.0);
            let rect_at = |origin| Rect::from_min_size(origin, Vec2::new(800.0, 600.0));
            raw.viewports.get_mut(&ViewportId::ROOT).unwrap().inner_rect = Some(rect_at(root_origin));
            raw.viewports.insert(child, egui::ViewportInfo { inner_rect: Some(rect_at(child_origin)), ..Default::default() });
            ctx.begin_pass(raw);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |app| {
                assert!(app.execute(&ctx, "file.detach_tab"));
            }));
            host.collect(&ctx);
            let position = host.windows[1].initial_rect.unwrap().min;
            assert!(position.distance(child_origin) < position.distance(root_origin));
            ctx.end_pass().textures_delta.clear();
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        #[test]
        fn a_linux_host_that_requires_native_windows_refuses_an_embedded_integration() {
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let mut host = NativeWindows::new(app()).require_linux_windows(&ctx);
            let key = host.root.views[0].view_key();
            assert!(!host.root.request_detach_tab(key, None));
            assert!(host.root.tab_with_key(key).is_some());
            assert!(host.windows.is_empty());
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn linux_restores_a_covering_root_before_mounting_its_existing_documents() {
            use craft::host::target::{Backend, WindowState};
            for (backend, state) in
                [(Backend::Wayland, WindowState::Maximized), (Backend::Wayland, WindowState::Fullscreen), (Backend::X11, WindowState::Fullscreen)]
            {
                let ctx = native_context(backend, WindowState::Normal);
                let mut host = NativeWindows::new(app());
                let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                assert!(host.root.request_detach_tab(key, None));
                host.collect(&ctx);
                // This earlier test state already has detached windows; restoration
                // still exercises the modeled native fallback on either backend.
                host.require_native = true;
                let covering = native_context(backend, state);
                let output = covering.run_logic(&egui::RawInput::default(), |ctx| assert!(!host.native_windows_ready(ctx)));
                assert!(
                    output.viewport_commands[&ViewportId::ROOT].iter().any(|command| { matches!(command, egui::ViewportCommand::Fullscreen(false)) })
                );
                assert!(
                    output.viewport_commands[&ViewportId::ROOT].iter().any(|command| { matches!(command, egui::ViewportCommand::Maximized(false)) })
                );
                assert!(host.root.session.get(id).unwrap().dirty);
                assert!(host.windows[0].app.tab_with_key(key).is_some());
                assert!(!host.windows[0].app.window_close_requested, "restoring the root does not close the child");
                assert!(host.native_windows_ready(&ctx), "native mounts resume once the root reports its restored state");
            }
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn wayland_rehomes_a_remaining_window_with_its_live_work_and_file_intake() {
            let ctx = native_context(craft::host::target::Backend::Wayland, craft::host::target::WindowState::Normal);
            let mut host = NativeWindows::new(app());
            host.root.restore_last_view = true;
            host.root.always_default_view = false;
            let directory = tempfile::tempdir().unwrap();
            let remembered = directory.path().join("closed-in-child.pdf").to_string_lossy().into_owned();
            let (intake, sender) = craft::platform::open::FileIntake::new(craft::host::Wake::none());
            host.root.intake = intake;
            let scope = crate::agent_scope::deny_all();
            host.root.agent_guard = Some(scope.clone());
            host.root.hold_agent_input(scope.clone());
            let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            let bytes = host.root.session.get(id).unwrap().saved_bytes();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.views[0].go_to_page(1);
                child.views[0].view.zoom = 2.25;
                child.views[0].view.fit = crate::canvas::Fit::None;
                child.open_bytes(&ctx, "closed-in-child.pdf", Some(remembered.clone()), bytes.as_ref().clone()).unwrap();
                child.remember_export_folder(remembered.clone().into(), directory.path().to_owned());
                let index = child.views.len() - 1;
                child.views[index].go_to_page(2);
                child.close_tab(index);
                child.set_option(&ctx, "dialog", "properties").unwrap();
            });
            assert!(host.windows[0].app.props_session.is_some());
            for index in (0..host.root.views.len()).rev() {
                host.root.close_tab(index);
            }
            host.root.window_close_ready = true;
            host.rehome_to_root(&ctx);
            assert!(host.windows.is_empty());
            assert!(!host.root_hidden);
            assert!(!host.root.window_close_ready);
            assert!(std::sync::Arc::ptr_eq(host.root.agent_guard.as_ref().unwrap(), &scope));
            assert!(std::sync::Arc::ptr_eq(&host.root.agent_scope().unwrap(), &scope));
            assert!(host.root.props_session.is_some(), "the remaining window's dialog stays open");
            assert_eq!(host.root.export_folders.get(std::path::Path::new(&remembered)).map(std::path::PathBuf::as_path), Some(directory.path()));
            assert_eq!(host.root.views[0].view_key(), key);
            assert_eq!(host.root.views[0].current(), 1);
            assert_eq!(host.root.views[0].view.zoom, 2.25);
            assert!(host.root.session.get(id).unwrap().dirty);
            host.root.set_option(&ctx, "dialog", "none").unwrap();
            host.root.session.undo(id).unwrap();
            assert!(!host.root.session.get(id).unwrap().dirty);
            sender.open_bytes("after-close.pdf".to_owned(), bytes.as_ref().clone().into());
            host.root.open_intake(&ctx);
            assert!(host.root.views.iter().any(|view| host.root.session.get(view.id).unwrap().name == "after-close.pdf"));
            host.root.open_bytes(&ctx, "closed-in-child.pdf", Some(remembered), bytes.as_ref().clone()).unwrap();
            assert!(host.root.views.last().unwrap().current() > host.root.views[0].current(), "the closed file's remembered page survives rehoming");
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn wayland_rehome_applies_queued_root_edits_before_rechecking_close() {
            use eframe::App as _;
            let ctx = native_context(craft::host::target::Backend::Wayland, craft::host::target::WindowState::Normal);
            let mut host = NativeWindows::new(app());
            let (child_id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.views[host.root.active.unwrap()].id;
            for id in [root_id, child_id] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                host.root.session.undo(id).unwrap();
            }
            host.raw_input_hook(&ctx, &mut egui::RawInput::default());
            host.root.window_close_ready = true;
            // The UI can queue Redo after logic has approved closing a clean window.
            assert!(craft::ui::runtime::commands::fire(&ctx, "edit.redo", craft::ui::runtime::commands::FireSource::Automation));
            host.rehome_to_root(&ctx);
            assert!(!host.root.window_close_ready, "new work needs another save decision before replacing the root");
            assert!(host.root.window_close_requested);
            assert!(host.root.views.iter().any(|view| view.id == root_id));
            assert!(host.root.session.get(root_id).unwrap().dirty);
            assert!(!host.root.session.get(child_id).unwrap().dirty, "the queued edit must not reach the remaining document");
            host.raw_input_hook(&ctx, &mut egui::RawInput::default());
            assert!(!host.root.session.get(child_id).unwrap().dirty);
            host.root.session.undo(root_id).unwrap();
            host.root.window_close_ready = true;
            host.rehome_to_root(&ctx);
            assert!(host.windows.is_empty());
            assert_eq!(host.root.views[0].id, child_id);
            assert!(!host.root.session.get(child_id).unwrap().dirty);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn wayland_application_quit_keeps_asking_after_a_remaining_window_moves_to_the_root() {
            let ctx = native_context(craft::host::target::Backend::Wayland, craft::host::target::WindowState::Normal);
            let mut host = NativeWindows::new(app());
            let id = host.root.views[0].id;
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            super::super::request_application_quit(&ctx);
            host.advance_application_quit(&ctx);
            host.root.run_close_path(&ctx);
            host.advance_application_quit(&ctx);
            for index in (0..host.root.views.len()).rev() {
                host.root.close_tab(index);
            }
            host.rehome_to_root(&ctx);
            host.root.run_close_path(&ctx);
            assert!(host.root.quitting(), "the remaining document still receives the save question");
            let dialog = host.root.close_guard_dialog.unwrap();
            assert!(host.root.dialogs.cancel_by_id(&ctx, dialog));
            host.root.close_guard_pass(&ctx);
            host.advance_application_quit(&ctx);
            assert!(!host.quitting);
            assert!(!host.root.window_close_ready);
            assert!(host.root.session.get(id).unwrap().dirty);
            assert_eq!(host.root.views[0].view_key(), key);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn a_detached_wayland_window_uses_its_own_event_clipboard() {
            let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
                PdfCraftApp::install_runtime(&cc.egui_ctx);
                let mut root = app();
                root.use_wayland_clipboard(&cc.egui_ctx);
                NativeWindows::new(root)
            });
            harness.run_steps(4);
            let key = harness.state().root.views[0].view_key();
            assert!(harness.state_mut().root.request_detach_tab(key, None));
            harness.run_steps(5);
            let child = &mut harness.state_mut().windows[0].app;
            child.clipboard.offer_paste(vec![craft::platform::clipboard::Flavor::text("paste in child")]);
            assert_eq!(child.clipboard.read_text().unwrap().as_deref(), Some("paste in child"));
            assert!(child.put_text("copy from child"));
            assert!(harness.ctx.output(|output| {
                output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == "copy from child"))
            }));
        }

        #[test]
        fn automatic_ocr_is_still_recognized_after_detaching_with_a_redo_pending() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            let kept = host.root.active_ids().unwrap().1;
            for doc in [id, kept] {
                let word = pdfcraft_engine::ocr::PlacedWord {
                    text: "scanned".into(),
                    origin: [72.0, 200.0],
                    across: [60.0, 0.0],
                    up: [0.0, 12.0],
                    confidence: None,
                    source: "ocrs".into(),
                };
                host.root.session.apply(doc, pdfcraft_engine::Edit::AddOcrText { page: 0, words: vec![word] }).unwrap();
                host.root.auto_ocr_steps.push(host.root.session.get(doc).unwrap().undo_step().unwrap());
            }
            host.root.session.undo(id).unwrap();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let check_undo = |app: &mut PdfCraftApp| {
                app.posted_notices.clear();
                app.undo(&ctx);
                assert!(crate::notices::texts(app, &egui::Context::default()).iter().any(|text| text.contains("Scan & OCR ▸ Recognize text")));
            };
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.redo(&ctx);
                check_undo(child);
            }));
            check_undo(&mut host.root);
        }

        #[test]
        fn split_views_move_together_and_can_detach_again_from_the_child() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            host.root.active = Some(0);
            host.root.split_tab(&ctx, 0, false);
            let id = host.root.views[0].id;
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let keys: Vec<_> = host.windows[0].app.views.iter().map(|view| view.view_key()).collect();
            assert_eq!(keys.len(), 2);
            assert!(host.windows[0].app.views.iter().all(|view| view.id == id));
            assert!(host.windows[0].app.request_detach_tab(keys[1], None));
            host.collect(&ctx);
            assert!(host.windows[0].app.views.is_empty());
            assert_eq!(host.windows[1].app.views.len(), 2);
            assert!(host.root.session.get(id).is_some());
        }

        #[test]
        fn detaching_a_background_tab_preserves_the_active_tab_or_home() {
            use crate::menus::tab_context::Action;
            let ctx = egui::Context::default();
            for active in [Some(2), None] {
                let mut host = NativeWindows::new(app());
                host.root.active = active;
                let previous = active.map(|index| host.root.views[index].view_key());
                let background = host.root.views[0].view_key();

                host.root.document_window_count = crate::tab_windows::MAX_DOCUMENT_WINDOWS;
                host.root.tab_action(&ctx, Action::Detach(background));
                assert!(host.root.detach_request.is_none());
                assert_eq!(host.root.active, active, "a refused detach does not change the selection");

                host.update_window_count();
                host.root.tab_action(&ctx, Action::Detach(background));
                host.collect(&ctx);

                let root_active = host.root.active.map(|index| host.root.views[index].view_key());
                assert_eq!(root_active, previous);
                assert_eq!(host.windows[0].app.views[0].view_key(), background);
            }
        }

        #[test]
        fn managed_quit_reports_other_windows_and_cancelling_preserves_approved_tabs() {
            use craft::automation::{ControlChannel, ControlRequest};
            use serde_json::{Value, json};

            for dirty_child in [false, true] {
                let (sender, receiver) = std::sync::mpsc::channel();
                let mut root = app();
                root.attach_control(ControlChannel::new(receiver), None);
                let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
                    PdfCraftApp::install_runtime(&cc.egui_ctx);
                    NativeWindows::new(root)
                });
                let ctx = harness.ctx.clone();
                let (child_id, root_id, root_key) = {
                    let host = harness.state_mut();
                    let child_id = host.root.views[0].id;
                    assert!(host.root.request_detach_tab(host.root.views[0].view_key(), None));
                    host.collect(&ctx);
                    if dirty_child {
                        host.root.session.apply(child_id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
                    }
                    (child_id, host.root.views[0].id, host.root.views[0].view_key())
                };

                let (request, answer) = ControlRequest::new("ui.quit", Value::Null);
                sender.send(request).unwrap();
                harness.run_steps(1);
                let answer = answer.try_recv().expect("Quit should answer the normal control request");
                assert_eq!(answer["result"], json!({ "quitting": !dirty_child, "needs_confirmation": dirty_child }));
                if !dirty_child {
                    continue;
                }

                harness.run_steps(4);
                let host = harness.state_mut();
                assert!(host.root.window_close_ready);
                assert!(!host.root_hidden);
                assert_eq!(host.root.views[0].view_key(), root_key);
                let child = &mut host.windows[0].app;
                let dialog = child.close_guard_dialog.expect("the detached document still needs an answer");
                assert!(child.dialogs.cancel_by_id(&ctx, dialog));

                harness.run_steps(2);
                let host = harness.state();
                assert!(!host.quitting);
                assert!(!host.root.window_close_ready);
                assert!(!host.root_hidden);
                assert_eq!(host.root.views[0].view_key(), root_key);
                assert!(host.root.session.get(root_id).is_some());
                assert!(host.root.session.get(child_id).unwrap().dirty);
            }
        }

        #[test]
        fn closing_a_window_only_closes_its_own_documents_and_dirty_children_ask() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let id = host.root.views[0].id;
            let key = host.root.views[0].view_key();
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            assert_eq!(host.root.close_requested(&ctx), craft::ui::shell::embed::CloseDecision::Close);
            for index in (0..host.root.views.len()).rev() {
                host.root.close_tab(index);
            }
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.close_requested(&ctx), craft::ui::shell::embed::CloseDecision::Hold);
                assert!(child.close_guard.is_some());
                assert!(child.session.get(id).unwrap().dirty);
            }));
            assert!(host.root.session.get(id).is_some());
        }

        #[test]
        fn a_pending_copy_finishes_before_its_document_can_move() {
            use craft::host::{Host, ManualJobs, queue::Priority};
            use craft::platform::clipboard::{Clipboard, EventClipboard};
            let ctx = egui::Context::default();
            let jobs = std::sync::Arc::new(ManualJobs::new());
            let services = std::sync::Arc::new(Host::builder(crate::APP_INFO).jobs(jobs.clone()).build());
            let mut root = PdfCraftApp::for_unit_tests_on(services);
            let bytes = root.session.create_blank(300.0, 400.0, 1).unwrap();
            root.open_bytes(&ctx, "copy.pdf", None, bytes.as_ref().clone()).unwrap();
            root.open_bytes(&ctx, "other.pdf", None, bytes.as_ref().clone()).unwrap();
            let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let record = writes.clone();
            root.clipboard = Clipboard::new(EventClipboard::new(
                || 0,
                move |flavors| {
                    record.lock().unwrap().push(flavors[0].data.clone());
                    Ok(0)
                },
            ));
            let mut host = NativeWindows::new(root);
            let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            let other = host.root.views[1].view_key();
            host.root.text_copies.submit(id, Priority::BACKGROUND, |_| crate::state::CopyStep::Done("the completed document copy".to_owned()));
            assert!(!host.root.request_detach_tab(key, None));
            assert!(host.root.can_detach_tab(other), "a pending copy does not hold an unrelated document");
            jobs.run_all();
            assert!(!host.root.text_copies.contains(&id), "the worker has finished but its result has not been drained");
            assert!(!host.root.request_detach_tab(key, None));
            assert!(writes.lock().unwrap().is_empty());
            host.root.drain_text_copies(&ctx);
            assert_eq!(writes.lock().unwrap().as_slice(), [b"the completed document copy".to_vec()]);
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            assert!(host.windows[0].app.tab_with_key(key).is_some());
        }

        #[test]
        fn a_hidden_original_reserves_capacity_without_blocking_a_single_windows_updates() {
            use craft::update::updater::{Status, Updater};
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let updates = tempfile::tempdir().unwrap();
            host.root.updater = Updater::new(&crate::UPDATE_APP, "0.0.0")
                .with_source(std::sync::Arc::new(|| Ok(None)))
                .with_paths(craft::update::paths::Paths::under(updates.path()))
                .with_pins_path(updates.path().join("pins.json"));
            host.root.check_for_updates();
            assert!(matches!(host.root.updater.status(), Status::Idle), "two visible windows still refuse an update check");
            host.root_hidden = true;
            host.update_window_count();
            assert_eq!(host.root.document_window_count, 2, "the original still reserves a detach slot");
            assert_eq!(host.root.open_document_window_count, 1);
            assert_eq!(host.windows[0].app.open_document_window_count, 1);
            host.root.check_for_updates();
            assert!(matches!(host.root.updater.status(), Status::Checking), "one visible window permits the check");
            host.root.updater.settle_for_tests(&ctx);
            host.root.update_logic(&ctx);
            assert!(host.root.dialogs.is_open::<craft::update::stack_dialogs::UpdateCheckDialog>(), "the update flow also resumes");
            host.reveal_root(&ctx);
            assert_eq!(host.root.open_document_window_count, 2);
            assert_eq!(host.windows[0].app.open_document_window_count, 2);
        }

        fn answer_child_close_during_reopened_root_quit(host: &mut NativeWindows, ctx: &egui::Context, cancel_child: bool) {
            assert!(!host.root.window_close_requested, "the root waits while another window owns the quit stage");
            let child = host.windows[0].app.views[0].id;
            if cancel_child {
                host.root.session.apply(child, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |app| {
                app.run_close_path(ctx);
                if cancel_child {
                    assert!(app.quitting(), "the other window has a real unsaved-changes question");
                    let dialog = app.close_guard_dialog.unwrap();
                    assert!(app.dialogs.cancel_by_id(ctx, dialog));
                    app.close_guard_pass(ctx);
                }
            }));
            host.advance_application_quit(ctx);
            if cancel_child {
                assert!(!host.quitting);
                assert!(host.root.session.get(child).unwrap().dirty, "Cancel preserves the other window's work");
            }
        }

        fn check_reopened_root_close(application_quit_pending: bool, root_is_current: bool, cancel_child: bool) {
            use craft::quit::{CloseAnswer, CloseGuard, CloseScope, GuardStep};
            let ctx = egui::Context::default();
            let mut root = PdfCraftApp::for_unit_tests();
            root.reopen_last_session = true;
            let bytes = root.session.create_blank(300.0, 400.0, 1).unwrap();
            root.open_bytes(&ctx, "detached.pdf", Some("/tmp/detached.pdf".to_owned()), bytes.as_ref().clone()).unwrap();
            root.open_bytes(&ctx, "original.pdf", Some("/tmp/original.pdf".to_owned()), bytes.as_ref().clone()).unwrap();
            let mut host = NativeWindows::new(root);
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let old = host.root.views[0].id;
            let snapshot = host.root.open_session();
            host.root.session_keeper.quit_started(|| snapshot);
            let mut guard = CloseGuard::new(CloseScope::Quit, [old]);
            assert_eq!(guard.answer(CloseAnswer::DontSave), GuardStep::Discard(old));
            host.root.close_tab(0);
            assert_eq!(guard.discarded(), GuardStep::Finished);
            host.root.close_guard = Some(guard);
            let first_close = host.combined_settings();
            assert!(first_close.session.last_session.as_deref().is_some_and(|session| session.contains("original.pdf")));
            host.root_hidden = true;
            host.quitting = application_quit_pending;
            host.quit_window = application_quit_pending.then_some(if root_is_current { 0 } else { host.windows[0].key });
            host.closing_settings = Some(first_close.clone());
            host.release_finished_root_quit();
            assert!(host.root.close_guard.is_some(), "the hidden root keeps its first close's session snapshot");
            assert!(host.root.session_to_save().documents.iter().any(|doc| doc.path.ends_with("original.pdf")));
            host.root.open_bytes(&ctx, "new.pdf", None, bytes.as_ref().clone()).unwrap();
            let new = host.root.views[0].id;
            host.root.session.apply(new, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            if application_quit_pending && !root_is_current {
                host.windows[0].app.window_close_requested = true;
            }
            host.reveal_root(&ctx);
            if application_quit_pending {
                assert!(!host.root_hidden, "new work remains visible to the application quit orchestrator");
                assert!(host.root.close_guard.is_none(), "the reopened root needs a fresh guard for its new work");
                assert_eq!(host.closing_settings.as_ref().unwrap().session.last_session, first_close.session.last_session);
                host.advance_application_quit(&ctx);
                assert!(host.quitting, "a fresh root close is not mistaken for cancellation");
                if !root_is_current {
                    answer_child_close_during_reopened_root_quit(&mut host, &ctx, cancel_child);
                }
                if !cancel_child {
                    assert!(host.quitting);
                    assert!(host.root.window_close_requested, "the orchestrator starts the root's fresh close at its turn");
                    host.root.run_close_path(&ctx);
                    host.advance_application_quit(&ctx);
                    assert!(host.quitting, "the new unsaved-changes question keeps application Quit pending");
                    assert_eq!(host.root.close_guard.as_ref().unwrap().current(), Some(&new));
                    assert!(host.root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
                    assert_eq!(host.closing_settings.as_ref().unwrap().session.last_session, first_close.session.last_session);
                    return;
                }
            }
            assert!(!host.root_hidden);
            assert!(host.root.close_guard.is_none());
            assert!(!host.root.session_to_save().documents.iter().any(|doc| doc.path.ends_with("original.pdf")));
            assert_eq!(host.root.close_requested(&ctx), craft::ui::shell::embed::CloseDecision::Hold);
            assert_eq!(host.root.close_guard.as_ref().unwrap().current(), Some(&new));
            assert!(host.root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>(), "the new edits get a save question");
        }

        #[test]
        fn a_reopened_root_asks_about_new_edits_after_its_first_close_finished() {
            for (application_quit_pending, root_is_current, cancel_child) in
                [(false, false, false), (true, true, false), (true, false, false), (true, false, true)]
            {
                check_reopened_root_close(application_quit_pending, root_is_current, cancel_child);
            }
        }

        #[test]
        fn detaching_keeps_the_original_external_file_change_guard() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let id = host.root.views[0].id;
            let key = host.root.views[0].view_key();
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("pdfcraft-detached-watch.pdf");
            let bytes = host.root.session.get(id).unwrap().saved_bytes();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            host.root.watch.known_now(id, &path);
            std::fs::write(&path, b"a different external version").unwrap();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert!(child.watch.disk_differs(&id, &path, Some(bytes.as_slice())));
            }));
            std::fs::remove_file(path).unwrap();
        }

        #[test]
        fn refusals_keep_the_tab_and_no_host_never_accepts_a_detach() {
            let mut app = app();
            let key = app.views[0].view_key();
            app.managed_windows = false;
            assert!(!app.request_detach_tab(key, None));
            app.managed_windows = true;
            app.ocr_verify.open = true;
            assert!(!app.request_detach_tab(key, None));
            app.ocr_verify.open = false;
            app.window_close_requested = true;
            assert!(!app.request_detach_tab(key, None));
            assert!(app.detach_request.is_none());
            assert_eq!(app.views.len(), 3);
        }

        #[test]
        fn a_full_host_refuses_detach_and_reserves_the_hidden_originals_slot() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let bytes = host.root.session.get(host.root.views[0].id).unwrap().saved_bytes();
            for number in 1..super::super::MAX_DOCUMENT_WINDOWS {
                host.root.open_bytes(&ctx, &format!("window-{number}.pdf"), None, bytes.as_ref().clone()).unwrap();
                let key = host.root.views.last().unwrap().view_key();
                assert!(host.root.request_detach_tab(key, None));
                host.collect(&ctx);
            }
            let key = host.root.views[0].view_key();
            let count = host.windows.len();
            host.root.active = Some(0);
            assert!(!host.root.request_detach_tab(key, None));
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                assert!(host.root.command(&ctx, "file.detach_tab").unwrap_err().contains("Close a window"));
                assert!(!host.root.execute(&ctx, "file.detach_tab"));
            }
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            assert!(!host.root.execute_detach_tab(key));
            assert!(
                host.root.posted_notices.contains(&craft::ui::notices::PostedNotice::new("Close a window before opening another document window"))
            );
            // A request queued before capacity changed must also leave room for reopening
            // the original window, even while that window is hidden.
            host.root_hidden = true;
            host.root.detach_request = Some((key, None));
            host.collect(&ctx);
            assert_eq!(host.windows.len(), count);
            assert!(host.root.tab_with_key(key).is_some());
        }

        #[test]
        fn edits_after_close_approval_reopen_the_save_guard_for_each_window() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let child_id = host.root.views[0].id;
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.views[0].id;
            host.root.window_close_requested = true;
            host.root.run_close_path(&ctx);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.window_close_requested = true;
                child.run_close_path(&ctx);
                assert!(child.window_close_ready);
            }));
            assert!(host.root.window_close_ready);
            // A completed save/discard flow can leave its finished Quit guard behind.
            // New work in the same frame must receive another question in either window.
            for (app, id) in [(&mut host.root, root_id), (&mut host.windows[0].app, child_id)] {
                use craft::quit::{CloseAnswer, CloseGuard, CloseScope, GuardStep};
                let mut guard = CloseGuard::new(CloseScope::Quit, [id]);
                assert_eq!(guard.answer(CloseAnswer::DontSave), GuardStep::Discard(id));
                assert_eq!(guard.discarded(), GuardStep::Finished);
                app.close_guard = Some(guard);
            }
            for id in [root_id, child_id] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            host.recheck_closes(&ctx);
            assert!(!host.root.window_close_ready);
            assert!(!host.windows[0].app.window_close_ready);
            host.root.run_close_path(&ctx);
            assert_eq!(host.root.close_guard.as_ref().unwrap().current(), Some(&root_id));
            assert!(host.root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.run_close_path(&ctx);
                assert_eq!(child.close_guard.as_ref().unwrap().current(), Some(&child_id));
                assert!(child.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
                assert!(child.session.get(child_id).unwrap().dirty);
            }));
            assert!(host.root.session.get(root_id).unwrap().dirty);
        }

        #[test]
        fn edits_before_close_approval_restart_a_finished_save_guard_for_each_window() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let child_id = host.root.views[0].id;
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.views[0].id;
            host.root.window_close_requested = true;
            host.root.run_close_path(&ctx);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.window_close_requested = true;
                child.run_close_path(&ctx);
                assert!(child.window_close_ready);
            }));
            assert!(host.root.window_close_ready);
            // A completed save/discard flow can leave its finished Quit guard behind.
            // New work in the same frame must receive another question in either window.
            for (app, id) in [(&mut host.root, root_id), (&mut host.windows[0].app, child_id)] {
                use craft::quit::{CloseAnswer, CloseGuard, CloseScope, GuardStep};
                let mut guard = CloseGuard::new(CloseScope::Quit, [id]);
                assert_eq!(guard.answer(CloseAnswer::DontSave), GuardStep::Discard(id));
                assert_eq!(guard.discarded(), GuardStep::Finished);
                app.close_guard = Some(guard);
            }
            // The final answer queues another close evaluation before approval.
            // A control-channel edit may arrive during that intervening frame.
            host.root.window_close_ready = false;
            host.root.window_close_requested = true;
            host.windows[0].app.window_close_ready = false;
            host.windows[0].app.window_close_requested = true;
            for id in [root_id, child_id] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            host.recheck_closes(&ctx);
            assert!(!host.root.window_close_ready);
            assert!(!host.windows[0].app.window_close_ready);
            host.root.run_close_path(&ctx);
            assert_eq!(host.root.close_guard.as_ref().unwrap().current(), Some(&root_id));
            assert!(host.root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                child.run_close_path(&ctx);
                assert_eq!(child.close_guard.as_ref().unwrap().current(), Some(&child_id));
                assert!(child.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
                assert!(child.session.get(child_id).unwrap().dirty);
            }));
            assert!(host.root.session.get(root_id).unwrap().dirty);
        }

        #[test]
        fn reopening_a_detached_file_focuses_its_live_document_and_routes_the_tool() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("pdfcraft-window-routing.pdf").to_string_lossy().into_owned();
            let bytes = host.root.session.get(host.root.views[0].id).unwrap().saved_bytes();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            host.root.open_bytes(&ctx, "detached.pdf", Some(path.clone()), bytes.as_ref().clone()).unwrap();
            let view = host.root.views.last().unwrap();
            let (id, key, page) = (view.id, view.view_key(), view.current());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.views[0].id;
            for doc in [id, root_id] {
                host.root.session.apply(doc, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            host.root.active = Some(0);
            let count = host.root.session.docs().len();
            assert_eq!(host.root.open_path_then(&ctx, &format!("{path}#page=2"), Some("edit.undo")), crate::OpenOutcome::Focused);
            assert!(host.root.pending_opens.is_empty());
            assert!(host.root.session.get(id).unwrap().dirty, "the routed tool waits for its own window");
            host.route_opens(&ctx);
            assert!(host.windows[0].focus_requested);
            assert!(host.windows[0].app.views[0].current() > page);
            assert!(!host.root.session.get(id).unwrap().dirty, "Undo ran on the detached document");
            assert!(host.root.session.get(root_id).unwrap().dirty, "the original window's document was untouched");
            let original_zoom = host.root.views[0].zoom();
            host.root.open_launch_path(&format!("{path}#page=3"), Some((craft::pages::PageDisplay::TwoUp, false)), Some(1.75));
            host.route_opens(&ctx);
            let view = &host.windows[0].app.views[0];
            assert_eq!((view.current(), view.view.display, view.zoom()), (2, craft::pages::PageDisplay::TwoUp, 1.75));
            assert_eq!(host.root.views[0].zoom(), original_zoom);
            assert_eq!(host.root.session.docs().len(), count);
            assert!(host.root.pending_opens.is_empty());
            std::fs::remove_file(path).unwrap();
        }

        #[test]
        fn simultaneous_opens_in_different_windows_join_one_pending_document() {
            let ctx = egui::Context::default();
            let jobs = std::sync::Arc::new(craft::host::ManualJobs::new());
            let services = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).jobs(jobs.clone()).build());
            let mut root = PdfCraftApp::for_unit_tests_on(services);
            let bytes = root.session.create_blank(300.0, 400.0, 3).unwrap();
            root.open_bytes(&ctx, "first.pdf", None, bytes.as_ref().clone()).unwrap();
            root.open_bytes(&ctx, "root.pdf", None, bytes.as_ref().clone()).unwrap();
            let mut host = NativeWindows::new(root);
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let count = host.root.session.docs().len();
            let unrelated = host.root.create_tab_group("Original group".into(), crate::tab_group::TabGroupColor::Blue);
            host.root.add_tab_to_group(0, unrelated);
            let destination = host.root.create_tab_group("Destination group".into(), crate::tab_group::TabGroupColor::Blue);
            let child_group = host.windows[0].app.create_tab_group("Child group".into(), crate::tab_group::TabGroupColor::Blue);
            host.windows[0].app.add_tab_to_group(0, child_group);
            assert_eq!(child_group, unrelated, "the windows have colliding local group identifiers");
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("pdfcraft-pending-windows.pdf").to_string_lossy().into_owned();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            assert_eq!(host.root.open_path_in_group(&path, Some((destination, crate::panes::Place::Main))), crate::OpenOutcome::Pending);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.open_path_then(&ctx, &format!("{path}#page=2"), Some("view.rotate.cw")), crate::OpenOutcome::Pending);
                assert_eq!(child.open_path_in_group(&path, Some((child_group, crate::panes::Place::Main))), crate::OpenOutcome::Pending);
                assert!(child.pending_opens.is_empty());
            }));
            host.route_opens(&ctx);
            assert_eq!(host.root.pending_opens.len(), 1);
            let commands: Vec<_> = host.root.pending_opens[0].then.iter().map(|command| command.name).collect();
            assert_eq!(commands, ["view.rotate.cw"]);
            assert!(matches!(
                &host.root.pending_opens[0].target_group,
                Some(crate::last_session::OpenGroup::Existing((group, crate::panes::Place::Main))) if *group == destination
            ));
            assert!(host.windows[0].app.pending_opens.is_empty());
            jobs.run_all();
            host.root.poll_pending_opens(&ctx);
            assert!(host.root.pending_opens.is_empty());
            assert_eq!(host.root.session.docs().iter().filter(|doc| doc.path.as_deref() == Some(path.as_str())).count(), 1);
            assert!(host.root.views.last().unwrap().current() > 0, "the second request's destination was retained");
            assert_eq!(host.root.views.last().unwrap().group, Some(destination), "the other window's group was not applied");
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.open_path(&path), crate::OpenOutcome::Focused);
                assert!(child.pending_opens.is_empty());
            }));
            host.route_opens(&ctx);
            assert_eq!(host.root.session.docs().len(), count + 1);
            std::fs::remove_file(path).unwrap();
        }

        #[test]
        fn a_hidden_root_stays_hidden_until_its_pending_document_can_be_drawn() {
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let jobs = std::sync::Arc::new(craft::host::ManualJobs::new());
            let services = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).jobs(jobs.clone()).build());
            let mut root = PdfCraftApp::for_unit_tests_on(services);
            let bytes = root.session.create_blank(300.0, 400.0, 3).unwrap();
            root.open_bytes(&ctx, "child.pdf", None, bytes.as_ref().clone()).unwrap();
            let mut host = NativeWindows::new(root);
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            host.root_hidden = true;
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("pending-root.pdf").to_string_lossy().into_owned();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            assert_eq!(host.root.open_path(&path), crate::OpenOutcome::Pending);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.open_path(&path), crate::OpenOutcome::Pending);
            }));
            let output = ctx.run_logic(&egui::RawInput::default(), |ctx| host.route_opens(ctx));
            assert!(host.root_hidden);
            assert!(host.root.views.is_empty());
            assert!(
                output.viewport_commands.get(&ViewportId::ROOT).is_none_or(|commands| {
                    !commands.iter().any(|command| matches!(command, egui::ViewportCommand::Visible(true) | egui::ViewportCommand::Focus))
                }),
                "a pending open must not reveal a window whose UI is still skipped"
            );
            jobs.run_all();
            host.root.poll_pending_opens(&ctx);
            let output = ctx.run_logic(&egui::RawInput::default(), |ctx| host.reveal_root(ctx));
            assert!(!host.root_hidden);
            assert_eq!(host.root.views.len(), 1);
            assert!(output.viewport_commands[&ViewportId::ROOT].contains(&egui::ViewportCommand::Visible(true)));
            let commands = &output.viewport_commands[&ViewportId::ROOT];
            assert_eq!(commands.contains(&egui::ViewportCommand::Focus), !cfg!(target_os = "windows"));
            #[cfg(target_os = "windows")]
            assert!(commands.contains(&egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational)));
            host.root.close_tab(0);
            host.root_hidden = true;
            let missing = directory.path().join("missing.pdf").to_string_lossy().into_owned();
            assert_eq!(host.root.open_path(&missing), crate::OpenOutcome::Pending);
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.open_path(&missing), crate::OpenOutcome::Pending);
            }));
            host.route_opens(&ctx);
            jobs.run_all();
            host.root.poll_pending_opens(&ctx);
            host.forward_hidden_notices(&ctx);
            assert!(host.root_hidden, "a failed open reports on the visible document window");
            assert!(host.root.posted_notices.is_empty());
            let messages = crate::notices::texts(&mut host.windows[0].app, &ctx);
            assert!(messages.iter().any(|message| message.contains("missing.pdf")), "the requesting window receives the failure");
        }

        #[test]
        fn local_and_other_window_follow_up_commands_keep_request_order() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("ordered-owner.pdf").to_string_lossy().into_owned();
            let bytes = host.root.session.create_blank(300.0, 400.0, 3).unwrap();
            host.root.open_bytes(&ctx, "ordered-owner.pdf", Some(path.clone()), bytes.as_ref().clone()).unwrap();
            let owner = host.root.views.last().unwrap().id;
            let before = host.root.session.get(owner).unwrap().info.pages.len();
            host.root.session.apply(owner, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.open_path_then(&ctx, &path, Some("page.insert_blank")), crate::OpenOutcome::Focused);
            }));
            assert_eq!(host.root.open_path_then(&ctx, &path, Some("edit.undo")), crate::OpenOutcome::Focused);
            host.route_opens(&ctx);
            let doc = host.root.session.get(owner).unwrap();
            assert_eq!(doc.info.pages.len(), before, "the later Undo must take back the earlier queued insertion");
            assert!(doc.dirty, "the edit made before the queued requests remains");
            host.root.session.redo(owner).unwrap();
            assert!(host.root.session.get(owner).unwrap().info.pages.len() > before);
            let next_path = directory.path().join("next.pdf").to_string_lossy().into_owned();
            host.root.open_bytes(&ctx, "next.pdf", Some(next_path.clone()), bytes.as_ref().clone()).unwrap();
            let next = host.root.views.last().unwrap().id;
            host.root.session.apply(next, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.active = host.root.tab_showing(&path);
            assert!(host.root.execute(&ctx, "export.text"));
            assert!(host.root.modal_open());
            assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
                assert_eq!(child.open_path_then(&ctx, &next_path, Some("edit.undo")), crate::OpenOutcome::Focused);
            }));
            host.route_opens(&ctx);
            assert_eq!(host.root.active_ids().unwrap().1, owner, "a routed open must not change an Export dialog's source");
            assert!(host.root.session.get(next).unwrap().dirty);
            host.root.set_option(&ctx, "dialog", "none").unwrap();
            host.route_opens(&ctx);
            assert_eq!(host.root.active_ids().unwrap().1, next);
            assert!(!host.root.session.get(next).unwrap().dirty);
            assert!(host.root.session.get(owner).unwrap().dirty);
        }

        #[test]
        fn child_ui_commands_keep_their_owner_before_the_next_root_input_hook() {
            use eframe::App as _;
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let mut host = NativeWindows::new(app());
            let (child_id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.views[host.root.active.unwrap()].id;
            for id in [root_id, child_id] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            host.raw_input_hook(&ctx, &mut egui::RawInput::default());
            assert!(host.command_window.is_none());
            let viewport = ViewportId::from_hash_of("child-ui-command");
            host.windows[0].viewport = Some(viewport);
            let mut input = egui::RawInput { viewport_id: viewport, events: vec![Event::WindowFocused(true)], ..Default::default() };
            input.viewports.entry(viewport).or_default().parent = Some(ViewportId::ROOT);
            host.raw_input_hook(&ctx, &mut input);
            assert!(host.command_window.is_none(), "the root hook has not selected the next frame's owner yet");
            let _ = ctx.run_logic(&input, |ctx| {
                assert!(craft::ui::runtime::commands::fire(ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Menu));
                assert!(with_shared(&mut host.root, &mut host.windows[0].app, |app| app.finish_window_output(ctx, None)));
            });
            host.raw_input_hook(&ctx, &mut egui::RawInput::default());
            assert!(host.root.session.get(root_id).unwrap().dirty, "the root's history must not receive the child's menu action");
            assert!(!host.root.session.get(child_id).unwrap().dirty);
        }

        #[test]
        fn quitting_freezes_the_reopen_list_but_keeps_current_preferences() {
            let mut host = NativeWindows::new(app());
            host.root.reopen_last_session = true;
            host.root.set_theme_preference(craft::theme::ModeChoice::Light);
            let frozen = host.combined_settings();
            let expected_session = frozen.session.last_session.clone();
            host.closing_settings = Some(frozen);
            let options = craft::settings::OpenOptions::new(craft::settings::Location::Memory);
            host.root.attach_settings(crate::settings::Store::open_with(options).0);
            host.root.set_theme_preference(craft::theme::ModeChoice::Dark);
            host.save_all();
            let saved = host.root.settings.as_ref().unwrap().get();
            assert_eq!(saved.layout.theme, Some(craft::theme::ModeChoice::Dark));
            assert_eq!(saved.session.last_session, expected_session);
        }

        #[test]
        fn frame_commands_follow_the_focused_document_window() {
            use eframe::App as _;
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let mut host = NativeWindows::new(app());
            let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root_id = host.root.views[0].id;
            for doc in [id, root_id] {
                host.root.session.apply(doc, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            let viewport = ViewportId::from_hash_of("focused-test-document");
            host.windows[0].viewport = Some(viewport);
            let mut input = egui::RawInput::default();
            input.viewports.entry(ViewportId::ROOT).or_default().focused = Some(false);
            input.viewports.entry(viewport).or_default().focused = Some(true);
            host.raw_input_hook(&ctx, &mut input);
            assert!(craft::ui::runtime::commands::fire(&ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Automation));
            // Moving focus before the next frame must not redirect the queued Undo.
            input.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(true);
            input.viewports.get_mut(&viewport).unwrap().focused = Some(false);
            host.raw_input_hook(&ctx, &mut input);
            assert!(!host.root.session.get(id).unwrap().dirty);
            assert!(host.root.session.get(root_id).unwrap().dirty);
        }

        #[test]
        fn a_detached_frame_command_keeps_the_agent_read_scope_when_routing_an_open() {
            use eframe::App as _;
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let mut host = NativeWindows::new(app());
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("recent.pdf");
            let bytes = host.root.session.create_blank(300.0, 400.0, 1).unwrap();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            host.root.open_bytes(&ctx, "recent.pdf", Some(path.to_string_lossy().into_owned()), bytes.as_ref().clone()).unwrap();
            let target = host.root.active_ids().unwrap().1;

            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let checked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            host.root.hold_agent_input(std::sync::Arc::new({
                let checked = checked.clone();
                move |candidate, use_| {
                    checked.lock().unwrap().push((candidate.to_path_buf(), use_));
                    Ok(())
                }
            }));

            let viewport = ViewportId::from_hash_of("detached-agent-command");
            let mut input = egui::RawInput::default();
            input.viewports.entry(viewport).or_default().focused = Some(true);
            host.windows[0].viewport = Some(viewport);
            host.windows[0].app.recent.push(crate::RecentFile {
                name: "recent.pdf".into(),
                path: path.to_string_lossy().into_owned(),
                pages: 1,
                size: bytes.len(),
            });
            host.root.active = Some(0);
            input.viewports.entry(ViewportId::ROOT).or_default().focused = Some(false);
            host.raw_input_hook(&ctx, &mut input);
            assert_eq!(host.command_window, Some(host.windows[0].key));
            let command = craft::keymap::CommandRef::with_params("file.open_recent", serde_json::json!({"index": 0}));
            assert!(craft::ui::runtime::commands::fire(&ctx, command, craft::ui::runtime::commands::FireSource::Automation));
            host.raw_input_hook(&ctx, &mut input);
            host.route_opens(&ctx);

            assert!(checked.lock().unwrap().contains(&(path, crate::agent_scope::FileUse::Read)));
            assert_eq!(host.root.active_ids().unwrap().1, target);
        }

        #[test]
        fn a_routed_file_open_retains_its_scope_after_the_input_pass() {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicUsize, Ordering};

            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("queued.pdf");
            let bytes = host.root.session.create_blank(300.0, 400.0, 1).unwrap();
            std::fs::write(&path, bytes.as_slice()).unwrap();
            let path = path.to_string_lossy();
            assert!(host.root.window_open_paths.reserve(&path));
            let reads = Arc::new(AtomicUsize::new(0));
            let guard: crate::agent_scope::Guard = Arc::new({
                let reads = reads.clone();
                move |_, use_| {
                    assert_eq!(use_, crate::agent_scope::FileUse::Read);
                    reads.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            });
            crate::agent_scope::confine(Some(&guard), || {
                assert_eq!(host.root.open_path(&path), crate::OpenOutcome::Pending);
            });
            let before_delivery = reads.load(Ordering::Relaxed);
            assert!(!host.root.window_open_requests.is_empty());
            host.route_opens(&ctx);
            assert!(reads.load(Ordering::Relaxed) > before_delivery, "delivery checks the original read scope");
        }

        #[test]
        fn closed_owner_commands_are_dropped_before_selecting_a_remaining_window() {
            use eframe::App as _;
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let mut host = NativeWindows::new(app());
            let (id, key) = (host.root.views[0].id, host.root.views[0].view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let other = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(other, None));
            host.collect(&ctx);
            let removed = host.windows[1].app.views[0].id;
            for id in [id, removed] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            let removed_viewport = ViewportId::from_hash_of("closing-command-owner");
            host.windows[1].viewport = Some(removed_viewport);
            let mut input = egui::RawInput::default();
            input.viewports.entry(ViewportId::ROOT).or_default().focused = Some(false);
            input.viewports.entry(removed_viewport).or_default().focused = Some(true);
            host.raw_input_hook(&ctx, &mut input);
            assert!(craft::ui::runtime::commands::fire(&ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Automation));
            host.windows.remove(1);
            input.viewports.get_mut(&removed_viewport).unwrap().focused = Some(false);
            for index in (0..host.root.views.len()).rev() {
                host.root.close_tab(index);
            }
            host.root_hidden = true;
            host.raw_input_hook(&ctx, &mut input);
            assert!(host.root.session.get(id).unwrap().dirty, "the removed window's queued Undo must not affect the remaining document");
            assert!(host.root.session.get(removed).unwrap().dirty);
            assert_eq!(host.command_owner(), Some(host.windows[0].key));
            assert!(craft::ui::runtime::commands::fire(&ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Automation));
            host.raw_input_hook(&ctx, &mut input);
            assert!(!host.root.session.get(id).unwrap().dirty, "the visible document owns commands while OS focus is being reassigned");
            assert!(host.root.views.is_empty());
        }

        #[test]
        fn fullscreen_refuses_a_queued_detach_instead_of_moving_the_tab_to_a_layer() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app()).require_native_windows();
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.root.toggle_full_screen_with_menu_bar();
            assert!(!host.native_windows_ready(&ctx));
            host.collect(&ctx);

            assert!(host.windows.is_empty());
            assert!(host.root.tab_with_key(key).is_some());
            assert!(!host.root.request_detach_tab(key, None));
        }

        #[test]
        fn existing_detached_tabs_stay_in_the_host_during_fullscreen_restore() {
            let ctx = egui::Context::default();
            let mut host = NativeWindows::new(app());
            let key = host.root.views[0].view_key();
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let mut host = host.require_native_windows();
            host.root.toggle_full_screen_with_menu_bar();

            assert!(!host.native_windows_ready(&ctx));
            assert!(!host.root.screen_mode.is_full_screen());
            assert_eq!(host.windows.len(), 1);
            assert!(host.windows[0].app.tab_with_key(key).is_some());
        }

        #[test]
        fn detached_origin_uses_the_new_window_scale_and_the_monitor_work_area() {
            let monitor = craft::behavior::Monitor::new(craft::behavior::MonitorKey::new("left", [1920, 1080]), [-1920, 0], [1920, 1080], 1.5)
                .with_work_px([-1920, 0], [1920, 1000]);
            let origin = super::clamp_window_origin(egui::pos2(-20.0, 900.0), Vec2::new(800.0, 600.0), &monitor, 1.0);
            assert_eq!(origin, egui::pos2(-1200.0, 100.0));
            let zoom = 1.25;
            let source = super::window_origin_points(origin, 1.5, zoom).unwrap();
            let child = super::window_origin_points(origin, 1.0, zoom).unwrap();
            assert_ne!(source, child);
            assert_eq!(child * zoom, origin);
        }

        #[test]
        fn root_os_focus_wins_over_a_stale_child_focus_report() {
            use eframe::App as _;
            let ctx = egui::Context::default();
            PdfCraftApp::install_runtime(&ctx);
            let mut host = NativeWindows::new(app());
            let (child, key) = (host.root.views[0].id, host.root.views[0].view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            let root = host.root.views[host.root.active.unwrap()].id;
            for id in [root, child] {
                host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            }
            let viewport = ViewportId::from_hash_of("stale-focused-child");
            host.windows[0].viewport = Some(viewport);
            host.command_window = Some(host.windows[0].key);
            let mut input = egui::RawInput::default();
            input.viewports.entry(ViewportId::ROOT).or_default().focused = Some(true);
            input.viewports.entry(viewport).or_default().focused = Some(true);
            host.raw_input_hook(&ctx, &mut input);
            assert!(host.command_window.is_none());
            assert!(craft::ui::runtime::commands::fire(&ctx, "edit.undo", craft::ui::runtime::commands::FireSource::Automation));
            host.raw_input_hook(&ctx, &mut input);
            assert!(!host.root.session.get(root).unwrap().dirty);
            assert!(host.root.session.get(child).unwrap().dirty, "the child's old focus report must not redirect the root's command");
        }

        #[test]
        fn the_host_draws_the_detached_document_and_keeps_it_after_the_original_closes() {
            let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
                PdfCraftApp::install_runtime(&cc.egui_ctx);
                NativeWindows::new(app())
            });
            harness.run_steps(4);
            let (key, id) = {
                let view = &harness.state().root.views[0];
                (view.view_key(), view.id)
            };
            assert!(harness.state_mut().root.request_detach_tab(key, None));
            harness.run_steps(5);
            assert_eq!(harness.state().windows.len(), 1);
            assert!(harness.query_by_role_and_label(egui::accesskit::Role::Tab, "first.pdf").is_some());
            let root = &mut harness.state_mut().root;
            let options = craft::settings::OpenOptions::new(craft::settings::Location::Memory);
            root.attach_settings(crate::settings::Store::open_with(options).0);
            root.set_theme_preference(craft::theme::ModeChoice::Light);
            root.window_close_requested = true;
            harness.run_steps(4);
            assert!(harness.state().root_hidden);
            let root = &mut harness.state_mut().root;
            assert_eq!(root.settings.as_ref().unwrap().get().layout.theme, Some(craft::theme::ModeChoice::Light));
            root.set_theme_preference(craft::theme::ModeChoice::Dark);
            // A delayed duplicate close must not persist another snapshot for the hidden root.
            root.window_close_requested = true;
            harness.run_steps(4);
            let root = &harness.state().root;
            assert_eq!(root.settings.as_ref().unwrap().get().layout.theme, Some(craft::theme::ModeChoice::Light));
            assert!(harness.state().root.session.get(id).is_some());
            assert!(harness.query_by_role_and_label(egui::accesskit::Role::Tab, "first.pdf").is_some());
        }

        fn harness() -> Harness<'static, PdfCraftApp> {
            let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
                PdfCraftApp::install_runtime(&cc.egui_ctx);
                app()
            });
            harness.run_steps(4);
            harness
        }

        fn drag(harness: &mut Harness<'static, PdfCraftApp>, to: Pos2, cancel: bool, pointer_gone: bool) {
            let from = harness.get_by_role_and_label(egui::accesskit::Role::Tab, "first.pdf").rect().center();
            harness.event(Event::PointerMoved(from));
            harness.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            harness.run_steps(1);
            for step in 1..=8 {
                harness.event(Event::PointerMoved(from.lerp(to, step as f32 / 8.0)));
                harness.run_steps(1);
            }
            if cancel {
                harness.key_press(Key::Escape);
                harness.run_steps(1);
            }
            harness.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
            if pointer_gone {
                harness.event(Event::PointerGone);
            }
            harness.run_steps(4);
        }

        #[test]
        fn dragging_out_requests_a_new_window_and_escape_cancels() {
            for cancel in [false, true] {
                let mut harness = harness();
                let key = harness.state().views[0].view_key();
                drag(&mut harness, egui::pos2(1500.0, 1000.0), cancel, false);
                assert_eq!(harness.state().detach_request.map(|request| request.0), (!cancel).then_some(key));
                assert_eq!(harness.state().views.len(), 3, "the host owns the transfer after the strip's pass");
            }
        }

        #[test]
        fn horizontal_drag_reorders_without_opening_a_window() {
            let mut harness = harness();
            let key = harness.state().views[0].view_key();
            let to = harness.get_by_role_and_label(egui::accesskit::Role::Tab, "third.pdf").rect().right_center();
            drag(&mut harness, to, false, false);
            assert!(harness.state().detach_request.is_none());
            assert_ne!(harness.state().views[0].view_key(), key);
        }

        #[test]
        fn a_release_that_also_loses_the_pointer_still_detaches() {
            let mut harness = harness();
            let key = harness.state().views[0].view_key();
            let released = egui::pos2(1500.0, 1000.0);
            let expected = harness.ctx.input(|input| input.viewport().inner_rect.map(|rect| rect.min + released.to_vec2()));
            drag(&mut harness, released, false, true);
            assert_eq!(harness.state().detach_request, Some((key, expected)));
        }

        #[test]
        fn keyboard_tab_menu_moves_the_focused_tab() {
            let mut harness = harness();
            let key = harness.state().views[0].view_key();
            harness.get_by_role_and_label(egui::accesskit::Role::Tab, "first.pdf").focus();
            harness.run_steps(1);
            // A collection owns the roving focus: Home moves its lead to the first tab.
            harness.key_press(Key::Home);
            harness.run_steps(1);
            harness.key_press_modifiers(Modifiers::SHIFT, Key::F10);
            harness.run_steps(2);
            assert_eq!(harness.state().panes.tab_menu.map(|(_, tab)| tab), Some(key));
            harness.get_by_label("Move Tab to New Window").focus();
            harness.run_steps(1);
            harness.key_press(Key::Enter);
            harness.run_steps(4);
            assert_eq!(harness.state().detach_request.map(|request| request.0), Some(key));
        }

        #[test]
        fn window_preferences_share_stamp_bytes_and_keep_local_work() {
            use std::sync::Arc;
            let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
                PdfCraftApp::install_runtime(&cc.egui_ctx);
                NativeWindows::new(app())
            });
            let ctx = harness.ctx.clone();
            let host = harness.state_mut();
            let data = host.root.session.create_blank(200.0, 300.0, 1).unwrap();
            host.root.custom_stamps.push(crate::stamps_ui::CustomStamp {
                category: "Review".into(),
                name: "First".into(),
                file: "stamp.pdf".into(),
                page: 0,
                data: data.clone(),
                line: None,
            });
            assert!(host.root.request_detach_tab(host.root.views[0].view_key(), None));
            host.collect(&ctx);
            let child = &mut host.windows[0].app;
            assert!(Arc::ptr_eq(&child.custom_stamps[0].data, &data));
            child.fill_text_border = 2.0;
            child.last_session.active = Some("local.pdf".into());
            host.root.custom_stamps[0].name = "Updated".into();
            host.root.fill_text_default.width = 3.0;
            host.root.show_page_edge_shadows = !host.root.show_page_edge_shadows;
            harness.run_steps(3);
            let host = harness.state();
            let child = &host.windows[0].app;
            assert_eq!(child.show_page_edge_shadows, host.root.show_page_edge_shadows);
            assert_eq!(child.custom_stamps[0].name, "Updated");
            assert!(Arc::ptr_eq(&child.custom_stamps[0].data, &data));
            assert_eq!(child.fill_text_default, host.root.fill_text_default);
            assert_eq!(child.fill_text_border, 2.0);
            assert_eq!(child.last_session.active.as_deref(), Some("local.pdf"));
        }

        #[test]
        fn window_preferences_propagate_in_both_directions_without_overwriting_local_drafts() {
            let mut root = app();
            let mut child = PdfCraftApp::for_unit_tests();
            child.initialize_window_preferences(&root);
            root.print_draft.range = "1-2".into();
            root.ocr_draft.from = 2;
            root.ocr_draft.output_folder = Some("old".into());
            child.print_draft.grayscale = !root.print_draft.grayscale;
            child.ocr_draft.deskew = !root.ocr_draft.deskew;
            child.comment_prefs.author = "Reviewer".into();
            child.set_selection_footer_percent(37);
            child.custom_reading_colors = pdfcraft_render::ReadingColors::BLACK_ON_WHITE.params;
            child.reduce_quality = pdfcraft_engine::optimize::ReduceQuality::Print;
            child.reopen_last_session = !root.reopen_last_session;
            child.recent.push(crate::RecentFile { name: "other.pdf".into(), path: "other.pdf".into(), pages: 1, size: 10 });
            root.sync_window_preferences(&child);
            assert_eq!(root.print_draft.range, "1-2");
            assert_eq!(root.ocr_draft.from, 2);
            assert!(root.ocr_draft.output_folder.is_none());
            assert_eq!(root.settings_snapshot().print, child.settings_snapshot().print);
            assert_eq!(root.settings_snapshot().behavior.ocr, child.settings_snapshot().behavior.ocr);
            assert_eq!(root.reopen_last_session, child.reopen_last_session);
            assert_eq!(root.comment_prefs.author, child.comment_prefs.author);
            assert!(root.views.iter().all(|v| v.session.selection_footer_percent == child.selection_footer_percent));
            assert_eq!(root.custom_reading_colors, child.custom_reading_colors);
            assert_eq!(root.reduce_quality, child.reduce_quality);
            assert_eq!(root.settings_snapshot().recent, child.settings_snapshot().recent);
            root.recent.clear();
            root.signature = Some(craft::review::SavedSignature::Typed("Reviewer".into()));
            child.sync_window_preferences(&root);
            assert!(child.recent.is_empty());
            assert_eq!(child.signature, root.signature);
        }

        #[test]
        fn each_print_switch_alone_updates_the_other_window() {
            let mut root = app();
            let mut child = PdfCraftApp::for_unit_tests();
            child.initialize_window_preferences(&root);
            child.print_draft.range = "2-4".into();
            let mut settings = serde_json::to_value(root.settings_snapshot()).unwrap();
            let print = settings["print"].as_object().unwrap().clone();
            for (key, value) in print {
                if let serde_json::Value::Bool(on) = value {
                    settings["print"][&key] = serde_json::Value::Bool(!on);
                    root.apply_settings(&serde_json::from_value(settings.clone()).unwrap());
                    assert_ne!(root.settings_snapshot().print, child.settings_snapshot().print, "{key}");
                    child.sync_window_preferences(&root);
                    assert_eq!(root.settings_snapshot().print, child.settings_snapshot().print, "{key}");
                    assert_eq!(child.print_draft.range, "2-4");
                }
            }
        }

        #[test]
        fn window_preferences_follow_saved_switches_except_local_panels() {
            // Exercise every switch in the preference schema, including newly added ones.
            let mut root = app();
            let mut child = PdfCraftApp::for_unit_tests();
            child.initialize_window_preferences(&root);
            let mut changed = serde_json::to_value(root.settings_snapshot()).unwrap();
            for section in ["layout", "behavior", "view", "print"] {
                for value in changed[section].as_object_mut().unwrap().values_mut() {
                    if let serde_json::Value::Bool(on) = value {
                        *on = !*on;
                    }
                }
            }
            root.apply_settings(&serde_json::from_value(changed).unwrap());
            child.sync_window_preferences(&root);
            let mut expected = root.settings_snapshot();
            let actual = child.settings_snapshot();
            assert_ne!(expected.behavior.comments_panel_closed, actual.behavior.comments_panel_closed);
            assert_ne!(expected.behavior.right_panel_closed, actual.behavior.right_panel_closed);
            expected.behavior.comments_panel_closed = actual.behavior.comments_panel_closed;
            expected.behavior.right_panel_closed = actual.behavior.right_panel_closed;
            assert_eq!(expected.layout, actual.layout);
            assert_eq!(expected.behavior, actual.behavior);
            assert_eq!(expected.view, actual.view);
            assert_eq!(expected.print, actual.print);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::NativeWindows;
