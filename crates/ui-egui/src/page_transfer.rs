//! Copy selected Organize pages into another open document, using the same insertion edit as
//! Paste pages. The source is a bounded snapshot, not a file path or a system drag payload.

use egui::{Context, Id, Key};
use pdfcraft_engine::{DocId, Edit, FieldConflicts};

use crate::{PageClip, PdfCraftApp};

#[derive(Clone, Debug)]
pub(crate) struct PageDrag {
    clip: PageClip,
    generation: u64,
}

fn incoming_id() -> Id {
    Id::unique("organize-incoming-page-drag")
}

pub(crate) fn incoming(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(incoming_id())).unwrap_or(false)
}

impl PdfCraftApp {
    fn held_page_drag(&self) -> Option<&PageDrag> {
        self.views.iter().find_map(|view| view.page_drag.as_ref())
    }

    pub(crate) fn page_drag_source(&self) -> Option<DocId> {
        self.held_page_drag().map(|drag| drag.clip.from)
    }

    pub(crate) fn dragging_pages_to(&self, target: DocId) -> bool {
        self.page_drag_source().is_some_and(|source| source != target)
    }

    /// Run after the tab strip (which may activate the destination) and before drawing its grid.
    pub(crate) fn prepare_page_drag(&mut self, ctx: &Context) {
        let cancel = self.modal_open()
            || self.palette_open
            || egui::Popup::is_any_open(ctx)
            || !ctx.input(|i| i.focused)
            || ctx.input(|i| i.key_pressed(Key::Escape));
        if cancel {
            self.cancel_page_drag();
        }
        let incoming = self.active_ids().is_some_and(|(_, id)| self.dragging_pages_to(id)) && !cancel;
        ctx.data_mut(|d| d.insert_temp(incoming_id(), incoming));
    }

    fn cancel_page_drag(&mut self) {
        for view in &mut self.views {
            if view.page_drag.take().is_some() {
                view.org_drag = None;
            }
        }
    }

    /// Called after pending edits, so snapshots contain current unsaved content. A source edit
    /// during the gesture invalidates its page indices; it must never insert different pages.
    pub(crate) fn finish_page_drag(&mut self, ctx: &Context) {
        if self.modal_open()
            || self.palette_open
            || egui::Popup::is_any_open(ctx)
            || !ctx.input(|i| i.focused)
            || ctx.input(|i| i.key_pressed(Key::Escape))
        {
            self.cancel_page_drag();
            return;
        }
        let released = ctx.input(|i| i.pointer.primary_released());
        if self.held_page_drag().is_none() && !released && ctx.input(|i| i.pointer.primary_down()) {
            let Some((index, id)) = self.active_ids() else { return };
            let Some(view) = self.views.get(index) else { return };
            let Some(pages) = view.org_drag.as_ref().filter(|p| !p.is_empty()) else { return };
            let Some(doc) = self.session.get(id) else { return };
            if !doc.allows_assembly() || !doc.allows_copying() || pages.iter().any(|p| *p >= doc.info.pages.len()) {
                return;
            }
            let drag = PageDrag {
                clip: PageClip { password: doc.password.clone(), from: id, name: doc.name.clone(), bytes: doc.bytes.clone(), pages: pages.clone() },
                generation: doc.edit_generation(),
            };
            if let Some(view) = self.views.get_mut(index) {
                view.page_drag = Some(drag);
            }
        }
        if !released {
            // A window losing its pointer without a release must not retain a stale transfer.
            if !ctx.input(|i| i.pointer.primary_down()) {
                self.cancel_page_drag();
            }
            return;
        }
        let Some(drag) = self.held_page_drag().cloned() else { return };
        self.cancel_page_drag();
        let Some(point) = ctx.input(|i| i.pointer.interact_pos()) else { return };
        self.drop_pages_at(ctx, point, drag);
    }

    fn drop_pages_at(&mut self, ctx: &Context, point: egui::Pos2, drag: PageDrag) {
        let here = self.current_window();
        if let Some(screen) = self.screen_pos(point)
            && self.window_geometry.get(&here).is_some_and(|g| !g.rect.contains(screen))
            && let Some(other) = self.window_under(screen, here)
            && let Some(geometry) = self.window_geometry.get(&other)
        {
            let local = screen - geometry.origin.to_vec2();
            let tab = geometry.tabs.iter().find(|(_, r)| r.contains(local)).map(|(id, _)| *id);
            self.with_window(other, |app| {
                if app.modal_open() || app.palette_open {
                    return;
                }
                if let Some(id) = tab {
                    app.append_on_tab(id, drag);
                } else if let Some((index, _)) = app.active_ids()
                    && let Some(view) = app.views.get(index).filter(|v| v.organize)
                    && view.transfer_grid.0.contains(local)
                    && let Some(at) = crate::canvas::drop_gap(&view.transfer_grid.1, local)
                {
                    app.insert_drag(drag, at);
                }
            });
            ctx.request_repaint();
            return;
        }
        if let Some(id) = self.window_geometry.get(&here).and_then(|g| g.tabs.iter().find(|(_, r)| r.contains(point))).map(|(id, _)| *id) {
            self.append_on_tab(id, drag);
            return;
        }
        let Some((index, target)) = self.active_ids() else { return };
        if target == drag.clip.from {
            return; // The existing grid handles same-document reorder and modifier-copy.
        }
        let Some(view) = self.views.get(index).filter(|v| v.organize) else { return };
        let Some(at) = view.grid_gap else { return }; // A release outside the grid cancels.
        self.insert_drag(drag, at);
    }

    fn append_on_tab(&mut self, id: DocId, drag: PageDrag) {
        if id == drag.clip.from {
            return;
        }
        let Some(index) = self.views.iter().position(|v| v.id == id) else { return };
        let Some(doc) = self.session.get(id).filter(|d| d.allows_assembly()) else { return };
        let at = doc.info.pages.len();
        self.active = Some(index);
        self.views[index].open_organize();
        self.insert_drag(drag, at);
    }

    fn insert_drag(&mut self, drag: PageDrag, at: usize) {
        let Some((index, target)) = self.active_ids() else { return };
        if target == drag.clip.from {
            return;
        }
        let Some(source) = self.session.get(drag.clip.from) else { return };
        if source.edit_generation() != drag.generation
            || !std::sync::Arc::ptr_eq(&source.bytes, &drag.clip.bytes)
            || !source.allows_assembly()
            || !source.allows_copying()
        {
            self.notify_tr("The document changed while you were choosing a file, so nothing was changed.");
            return;
        }
        if !self.session.get(target).is_some_and(|d| d.allows_assembly()) {
            return;
        }
        let count = drag.clip.pages.len();
        if self.apply_edit(Edit::InsertPagesFrom {
            name: drag.clip.name,
            bytes: drag.clip.bytes,
            password: drag.clip.password,
            pages: Some(drag.clip.pages),
            at,
            field_conflicts: FieldConflicts::Rename,
        }) && let Some(view) = self.views.get_mut(index)
        {
            view.select_pages(&(at..at.saturating_add(count)).collect::<Vec<_>>());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WindowId, WindowOp, windows::WindowGeometry};
    use egui::{Rect, pos2, vec2};

    #[test]
    fn dropping_in_another_windows_grid_preserves_source_and_selects_the_copy() {
        let ctx = Context::default();
        let mut app = PdfCraftApp::new();
        for name in ["one.pdf", "two.pdf"] {
            let bytes = app.session.create_blank(200., 300., 3).unwrap();
            app.open_bytes(name, None, bytes.as_ref().clone()).unwrap();
        }
        let source = app.views[0].id;
        let target = app.views[1].id;
        app.queue_window_op(WindowOp::MoveTab { doc: target, from: WindowId::ROOT, to: None, at: None });
        app.apply_window_ops(&ctx);
        let other = app.window_ids()[1];
        for (window, x) in [(WindowId::ROOT, 0.), (other, 1000.)] {
            let origin = pos2(x, 0.);
            app.window_geometry
                .insert(window, WindowGeometry { known: true, origin, rect: Rect::from_min_size(origin, vec2(900., 800.)), ..Default::default() });
        }
        app.with_window(other, |a| {
            let v = &mut a.views[0];
            v.open_organize();
            v.transfer_grid =
                (Rect::from_min_max(pos2(0., 100.), pos2(800., 750.)), vec![(1, Rect::from_min_size(pos2(200., 200.), vec2(180., 250.)))]);
        });
        let doc = app.session.get(source).unwrap();
        let drag = PageDrag {
            clip: PageClip { password: None, from: source, name: doc.name.clone(), bytes: doc.bytes.clone(), pages: vec![0, 2] },
            generation: doc.edit_generation(),
        };
        app.drop_pages_at(&ctx, pos2(1220., 230.), drag);
        assert_eq!(app.session.get(source).unwrap().info.pages.len(), 3);
        assert_eq!(app.session.get(target).unwrap().info.pages.len(), 5);
        assert_eq!(app.with_window(other, |a| a.views[0].target_pages()), Some(vec![1, 2]));
    }
}
