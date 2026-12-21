//! Each macOS document window shows a subset of the session's tabs. Moving a tab keeps its view and document alive.
use crate::{
    PdfCraftApp,
    panes::{Panes, Place},
};
use craft::ui::contract::{Props as _, ShowContainer as _, SizeLimits};
use craft::ui::runtime::windows::WindowHost;
use craft::ui::shell::{DocumentWindow, ScreenMode};
use std::collections::BTreeMap;

#[cfg(target_os = "macos")]
use std::sync::{Mutex, Weak};
#[cfg(target_os = "macos")]
use winit::window::Window;

/// Keep only weak references so the renderer can retire a document window.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct DialogWindows(Mutex<Vec<(eframe::ViewportWindowKey, Weak<Window>)>>);

#[cfg(target_os = "macos")]
impl eframe::ViewportHooks for DialogWindows {
    fn window_attached(&self, key: eframe::ViewportWindowKey, window: Weak<Window>) {
        if let Ok(mut windows) = self.0.lock() {
            windows.retain(|(old, _)| old.viewport_id() != key.viewport_id());
            windows.push((key, window));
        }
    }

    fn window_detached(&self, key: eframe::ViewportWindowKey) {
        if let Ok(mut windows) = self.0.lock() {
            windows.retain(|(old, _)| *old != key);
        }
    }
}

#[derive(Default)]
pub(crate) struct Windows {
    pub live: u64,
    pub enabled: bool,
    pub open_separately: bool,
    pub drag: Option<u64>,
    pub close: Option<u64>,
    next: u64,
    parked: BTreeMap<u64, State>,
    raise: Option<u64>,
    placed: Option<egui::Rect>,
}

struct State {
    active: Option<u64>,
    panes: Panes,
    dock: std::sync::Arc<craft::behavior::dock::Workspace<crate::side_panels::PanelId>>,
    mode: crate::Mode,
    screen: ScreenMode,
    title: String,
    placed: Option<egui::Rect>,
    combine: crate::combine_ui::CombineTab,
}

impl Windows {
    pub fn allocate(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

impl PdfCraftApp {
    pub(crate) fn add_document_view(&mut self, mut view: crate::DocView) {
        view.pane.window =
            if self.windows.enabled && self.windows.open_separately && !self.views.is_empty() { self.windows.allocate() } else { self.windows.live };
        self.views.push(view);
    }

    fn select_window(&mut self, id: u64) {
        if self.windows.live == id {
            return;
        }
        let state = self.windows.parked.remove(&id);
        let key = state.as_ref().map(|s| s.active);
        let State { active: _, panes, dock, mode, screen, title, placed, combine } = state.unwrap_or_else(|| State {
            active: None,
            panes: Panes::default(),
            dock: self.dock.clone(),
            mode: self.default_mode,
            screen: ScreenMode::default(),
            title: String::new(),
            placed: None,
            combine: Default::default(),
        });
        let old = State {
            active: self.active.and_then(|i| self.views.get(i)).filter(|v| v.pane.window == self.windows.live).map(|v| v.pane.key),
            panes: std::mem::replace(&mut self.panes, panes),
            dock: std::mem::replace(&mut self.dock, dock),
            mode: std::mem::replace(&mut self.mode, mode),
            screen: std::mem::replace(&mut self.screen_mode, screen),
            title: std::mem::replace(&mut self.window_title, title),
            placed: std::mem::replace(&mut self.windows.placed, placed),
            combine: std::mem::replace(&mut self.combine_tab, combine),
        };
        self.windows.parked.insert(self.windows.live, old);
        self.windows.live = id;
        self.active = match key {
            Some(None) => None,
            _ => key.flatten().and_then(|k| self.tab_with_key(k)).filter(|&i| self.views[i].pane.window == id).or_else(|| self.latest_window_tab(id)),
        };
    }

    fn latest_window_tab(&self, id: u64) -> Option<usize> {
        self.views.iter().enumerate().filter(|(_, v)| v.pane.window == id).max_by_key(|(_, v)| v.pane.shown_seq).map(|(i, _)| i)
    }

    pub(crate) fn detach_tab(&mut self, key: u64) {
        let Some(i) = self.tab_with_key(key) else { return };
        let id = self.windows.allocate();
        self.rehome(i, id, Place::Main);
        self.windows.raise = Some(id);
        if self.active == Some(i) {
            self.active = self.latest_window_tab(self.windows.live);
        }
    }

    fn rehome(&mut self, i: usize, id: u64, place: Place) {
        let view = &mut self.views[i];
        let group = view.group.take();
        view.pane.shown_seq = 0;
        view.pane.window = id;
        view.pane.place = place;
        view.pane.placed = true;
        if let Some(g) = group {
            self.cleanup_empty_group(g);
        }
        self.windows.drag = None;
    }

    pub(crate) fn receive_tab(&mut self, key: u64, place: Place, before: Option<u64>) {
        let Some(i) = self.tab_with_key(key) else { return };
        if place == Place::Second && self.panes.split.is_none() {
            self.panes.split = Some(crate::panes::Split::new(false));
        }
        let tabs = self.tabs_in(place);
        let to = before.and_then(|k| tabs.iter().position(|&n| self.views[n].pane.key == k)).unwrap_or(tabs.len());
        self.rehome(i, self.windows.live, place);
        self.active = Some(i);
        self.combine_tab.focused = false;
        self.move_tab_in_strip(i, &tabs, to);
        self.windows.raise = Some(self.windows.live);
    }

    #[cfg(target_os = "macos")]
    fn dialog_owner(&self, showing: u64) -> u64 {
        self.close_guard
            .as_ref()
            .and_then(|guard| guard.current())
            .and_then(|doc| self.asking_tab(*doc))
            .map_or(showing, |i| self.views[i].pane.window)
    }

    #[cfg(target_os = "macos")]
    fn show_file_panels(&mut self, ctx: &egui::Context) {
        let viewport = ctx.viewport_id();
        let parent = self.dialog_windows.0.lock().ok().and_then(|windows| windows.iter().find(|(key, _)| key.viewport_id() == viewport)?.1.upgrade());
        if let Some(panels) = self.file_panels.as_mut() {
            panels.pump_with(&mut self.dialogs, parent.as_deref());
        }
    }

    pub(crate) fn show_document_windows(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let host = WindowHost::of(&ctx);
        if let Some(i) = self.active
            && let Some(view) = self.views.get(i)
            && view.pane.window != self.windows.live
        {
            let id = view.pane.window;
            self.active = self.latest_window_tab(self.windows.live);
            self.select_window(id);
            self.active = Some(i);
            self.windows.raise = Some(id);
        }
        let mut ids = std::collections::BTreeSet::new();
        ids.extend(self.views.iter().map(|v| v.pane.window));
        ids.extend(self.windows.parked.iter().filter(|(_, s)| s.combine.open).map(|(&id, _)| id));
        if ids.is_empty() || self.combine_tab.open {
            ids.insert(self.windows.live);
        }
        let requested = self.windows.raise.take().filter(|id| ids.contains(id));
        let mut front = requested.unwrap_or(self.windows.live);
        let raise = requested.is_some();
        if !ids.contains(&front) {
            front = ids.first().copied().unwrap_or(front);
        }
        let showing = front;
        #[cfg(target_os = "macos")]
        let owner = self.dialog_owner(showing);
        let mut released = false;
        let mut previous: Option<egui::Rect> = None;
        for &id in &ids {
            self.select_window(id);
            let title = self.window_title.clone();
            let mut window = DocumentWindow::new(if title.is_empty() { "PdfCraft".to_owned() } else { title })
                .id_salt(("pdfcraft.document", id))
                .overlay(|overlay| overlay.size_limits(SizeLimits::at_least(egui::Vec2::from(crate::MIN_WINDOW_SIZE))));
            let rect = self.windows.placed.unwrap_or_else(|| match previous {
                Some(r) => DocumentWindow::cascaded(ui, r, r.size(), 24.0),
                None => egui::Rect::from_min_size(egui::pos2(60.0, 60.0), egui::vec2(1440.0, 920.0)),
            });
            window = window.first_placed(rect);
            if raise && id == front {
                window = window.raise();
            }
            let out = window
                .show(ui, |ui, _| {
                    let down = ui.input(|i| i.pointer.primary_released());
                    released |= down;
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.windows.drag = None;
                    }
                    #[cfg(target_os = "macos")]
                    if id == owner {
                        self.show_file_panels(ui.ctx());
                    }
                    self.window_ui(ui, id == showing);
                })
                .output;
            // The Window menu can select a tab in a different window during the shell pass.
            if let Some(view) = self.active.and_then(|i| self.views.get(i))
                && view.pane.window != id
            {
                let target = view.pane.window;
                let key = view.pane.key;
                if let Some(state) = self.windows.parked.get_mut(&target) {
                    state.active = Some(key);
                }
                self.windows.raise = Some(target);
                self.active = self.latest_window_tab(id);
            }
            if out.placed.is_some() {
                self.windows.placed = out.placed;
            }
            // The first native pass can precede the window manager reporting its frame.
            previous = Some(self.windows.placed.unwrap_or(rect));
            if out.focused && !raise && !self.modal_open() {
                front = id;
            }
            if out.close_requested.is_some() {
                self.windows.close = Some(id);
            }
        }
        self.select_window(front);
        self.windows.parked.retain(|id, _| ids.contains(id));
        if released
            && let Some(key) = self.windows.drag.take()
            && host.desktop_pointer().is_some_and(|at| host.viewport_at(at).is_none())
            && !self.modal_open()
        {
            self.detach_tab(key);
        }
        let closed = self.windows.close.take().filter(|_| !self.modal_open());
        if let Some(id) = closed {
            if ids.len() == 1 {
                self.request_quit(&ctx);
            } else {
                self.select_window(id);
                let keys = self.views.iter().filter(|v| v.pane.window == id).map(|v| v.pane.key).collect();
                self.close_tab_keys(&ctx, keys);
                if self.combine_tab.open && !self.modal_open() {
                    self.close_combine_tab(&ctx);
                }
            }
        }
        if self.windows.drag.is_some()
            && !released
            && craft::ui::runtime::drag::active::<craft::ui::contract::ListDrag<crate::chrome::doc_tabs::StripTab>>(&ctx).is_none()
        {
            self.windows.drag = None;
        }
        if front != showing || self.windows.raise.is_some() || closed.is_some() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FORM: &[u8] = include_bytes!("../tests/data/form.pdf");

    #[test]
    fn moving_a_tab_preserves_its_document_and_leaves_the_other_window_alone() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        for name in ["one.pdf", "two.pdf", "three.pdf"] {
            app.open_bytes(&ctx, name, None, FORM.to_vec()).unwrap();
        }
        let second = app.views[1].pane.key;
        let third = app.views[2].pane.key;
        let original = app.views[2].id;
        app.detach_tab(third);
        let dest = app.views[2].pane.window;
        assert_ne!(dest, 0);
        assert_eq!(app.tabs_in(Place::Main), [0, 1]);
        app.select_window(dest);
        assert_eq!(app.active_key(), Some(third));
        app.receive_tab(second, Place::Main, Some(third));
        assert_eq!(app.active_key(), Some(second));
        assert_eq!(app.tabs_in(Place::Main), [1, 2]);
        app.select_window(0);
        assert_eq!(app.active, Some(0));
        app.close_other_tabs(&ctx, 0);
        assert_eq!(app.views.len(), 3);
        app.receive_tab(third, Place::Main, None);
        assert_eq!(app.views[1].id, original);
        assert_eq!(app.active_key(), Some(third));
        app.select_window(dest);
        assert_eq!(app.active_key(), Some(second));
        assert_eq!(app.tabs_in(Place::Main), [2]);
        app.split_tab(&ctx, 2, false);
        assert_eq!(app.tabs_in(Place::Second), [3]);
        app.unsplit();
        assert_eq!(app.active_key(), Some(second));
        assert_eq!(app.tabs_in(Place::Main), [2]);
        app.receive_tab(third, Place::Second, None);
        app.settle_panes(&ctx);
        assert!(app.panes.split.is_some());
        assert_eq!(app.pane_front(Place::Second), app.tab_with_key(third));
    }

    #[test]
    fn ending_a_split_stays_in_the_window_with_the_duplicate() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&ctx, "one.pdf", None, FORM.to_vec()).unwrap();
        app.duplicate_tab(0);
        let duplicate = app.views[1].pane.key;
        app.detach_tab(duplicate);
        app.select_window(app.views[1].pane.window);
        app.toggle_split(&ctx);
        assert_ne!(app.active_key(), Some(duplicate));
        app.toggle_split(&ctx);
        assert_eq!(app.active_key(), Some(duplicate));
    }

    #[test]
    fn opening_separately_is_opt_in_and_the_first_file_uses_the_empty_window() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        assert!(!app.windows.open_separately);
        app.windows.open_separately = true;
        let saved = app.settings_snapshot();
        let mut app = PdfCraftApp::for_unit_tests();
        app.apply_settings(&saved);
        app.windows.enabled = true;
        for name in ["first.pdf", "second.pdf"] {
            app.open_bytes(&ctx, name, None, FORM.to_vec()).unwrap();
        }
        assert_eq!(app.views[0].pane.window, 0);
        assert_ne!(app.views[1].pane.window, 0);
        app.windows.enabled = false;
        app.open_bytes(&ctx, "third.pdf", None, FORM.to_vec()).unwrap();
        assert_eq!(app.views[2].pane.window, 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quitting_asks_on_the_window_owning_each_document() {
        use craft::quit::{CloseGuard, CloseScope};
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.windows.enabled = true;
        app.windows.open_separately = true;
        for name in ["one.pdf", "two.pdf"] {
            app.open_bytes(&ctx, name, None, FORM.to_vec()).unwrap();
        }
        let front = app.views[1].pane.window;
        assert_eq!(app.dialog_owner(front), front);
        app.close_guard = Some(CloseGuard::new(CloseScope::Quit, [app.views[0].id]));
        assert_ne!(app.dialog_owner(front), front);
        assert_eq!(app.dialog_owner(front), app.views[0].pane.window);
    }

    #[test]
    fn each_document_window_has_its_own_viewport_and_closes_independently() {
        use craft::host::target::ShellInfo;
        use craft::ui::shell::embed;
        use craft::window::system::FakeSystem;
        use std::{cell::RefCell, rc::Rc, sync::Arc};

        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let spec = craft::ui::InstallSpec::new(ShellInfo::default(), Arc::new(FakeSystem::new())).windowless_root();
        embed::install(&ctx, spec, &crate::fonts::ui_fonts(crate::i18n::Lang::EN)).unwrap();
        let children = Rc::new(RefCell::new(Vec::new()));
        let seen = children.clone();
        let closing = Rc::new(std::cell::Cell::new(None));
        let close = closing.clone();
        egui::Context::set_immediate_viewport_renderer(move |ctx, viewport| {
            let id = viewport.ids.this;
            let mut info = egui::ViewportInfo { parent: Some(viewport.ids.parent), ..Default::default() };
            if viewport.ids.parent == egui::ViewportId::ROOT {
                seen.borrow_mut().push((id, viewport.builder.position));
                if close.get() == Some(id) {
                    info.events.push(egui::ViewportEvent::Close);
                    close.set(None);
                }
            }
            let mut input = egui::RawInput {
                viewport_id: id,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
                ..Default::default()
            };
            input.viewports.insert(id, info);
            ctx.run_ui(input, viewport.viewport_ui_cb).textures_delta.clear();
        });
        let mut app = PdfCraftApp::for_unit_tests();
        app.windows.enabled = true;
        app.windows.open_separately = true;
        for name in ["one.pdf", "two.pdf"] {
            app.open_bytes(&ctx, name, None, FORM.to_vec()).unwrap();
        }
        let second = app.views[1].id;
        let mut frame = || {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                children.borrow_mut().clear();
                embed::logic(ui.ctx(), || embed::CloseDecision::Close);
                app.show_document_windows(ui);
            });
            output.textures_delta.clear();
            children.take()
        };
        let open = frame();
        assert_eq!(open.len(), 2);
        assert_ne!(open[0].0, open[1].0);
        assert_ne!(open[0].1, open[1].1);
        closing.set(Some(open[0].0));
        frame();
        assert_eq!(frame().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [open[1].0]);
        assert_eq!(app.views.len(), 1);
        assert_eq!(app.views[0].id, second);
    }
}
