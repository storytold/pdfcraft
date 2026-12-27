//! Read-only inspection of a page's tagged vector artwork.
use crate::PdfCraftApp;
use craft::behavior::ColumnWidth;
use craft::host::{
    Host, Wake,
    queue::{JobQueue, Priority, QueueOptions},
};
use craft::ui::{
    buttons::Button,
    contract::{Props as _, Show as _, ShowContainer as _},
    display::Text,
    layout_components::{Grid, Row},
    runtime::access::{Politeness, announce},
};
use pdfcraft_engine::{Document, PageObjectData};

const COLUMNS: &[ColumnWidth] = &[ColumnWidth::fill(1.), ColumnWidth::fill(1.)];

type Read = (usize, u64, Result<PageObjectData, String>);

#[derive(Default)]
pub(crate) struct Inspector {
    ready: Option<Read>,
    queue: Option<JobQueue<(), Read>>,
    pending: bool,
    selected: Option<usize>,
    pub(crate) pick: Option<(usize, u64, [f64; 2])>,
}

impl Inspector {
    fn request(&mut self, doc: &Document, page: usize, host: &Host, wake: Wake) {
        let generation = doc.edit_generation();
        // Keep a click only while waiting for the page it was made on.
        self.pick = self.pick.filter(|&(p, g, _)| (p, g) == (page, generation));
        if self.ready.as_ref().is_some_and(|(p, g, _)| (*p, *g) == (page, generation)) {
            return;
        }
        self.ready = None;
        self.selected = None;
        let queue = self
            .queue
            .get_or_insert_with(|| JobQueue::new(host.jobs_shared().clone(), wake, QueueOptions { name: "object-data", ..Default::default() }));
        if self.pending {
            let Some(answer) = queue.try_recv() else { return };
            self.pending = false;
            if (answer.result.0, answer.result.1) == (page, generation) {
                self.ready = Some(answer.result);
                return;
            }
        }
        let job = doc.object_data_job(page);
        queue.submit((), Priority::VISIBLE, move |_| {
            (page, generation, pdfcraft_engine::guard(job).unwrap_or_else(|_| Err("Object data could not be read".into())))
        });
        self.pending = true;
        #[cfg(target_arch = "wasm32")]
        queue.run_inline(1);
    }

    pub(crate) fn bounds(&self, page: usize, generation: u64) -> Option<[f64; 4]> {
        let (p, g, data) = self.ready.as_ref()?;
        if (*p, *g) != (page, generation) {
            return None;
        }
        Some(data.as_ref().ok()?.objects.get(self.selected?)?.bounds)
    }
}

pub(super) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let Some((index, id)) = app.active_ids() else { return };
    let Some(doc) = app.session.get(id) else { return };
    if !doc.has_object_data() {
        super::empty_state(ui, "info", tl!("This document has no object data."));
        return;
    }
    let view = &mut app.views[index];
    let page = view.current();
    let state = &mut view.session.object_data;
    state.request(doc, page, &app.host, app.wake.clone());
    let Some((_, _, data)) = &state.ready else {
        Text::new(tl!("Reading object data…")).show(ui);
        return;
    };
    let pick = state.pick.take();
    let data = match data {
        Ok(data) => data,
        Err(e) => {
            Text::new(crate::i18n::t(e).to_string()).show(ui);
            return;
        }
    };
    if data.objects.is_empty() {
        super::empty_state(ui, "info", tl!("This page has no tagged vector objects."));
        return;
    }
    let old = state.selected;
    if let Some((_, _, at)) = pick {
        state.selected = data.hit(at);
    }
    Row::new().show(ui, |ui, _| {
        if Button::new(tl!("Previous object")).enabled(state.selected.is_some_and(|i| i > 0)).show(ui).clicked() {
            state.selected = state.selected.and_then(|i| i.checked_sub(1));
        }
        let next = state.selected.map_or(0, |i| i + 1);
        if Button::new(tl!("Next object")).enabled(next < data.objects.len()).show(ui).clicked() {
            state.selected = Some(next);
        }
    });
    let selected = state.selected.and_then(|i| data.objects.get(i));
    if old != state.selected {
        let msg = selected.map_or_else(
            || tl!("No object selected").to_string(),
            |o| if o.title.is_empty() { tl!("Object selected").to_string() } else { o.title.clone() },
        );
        announce(ui.ctx(), msg, Politeness::Polite);
    }
    let Some(object) = selected else {
        Text::new(tl!("Select an object on the page or choose Next object.")).show(ui);
        return;
    };
    Text::new(if object.title.is_empty() { tl!("Unnamed object").to_string() } else { object.title.clone() }).show(ui);
    if object.properties.is_empty() {
        Text::new(tl!("This object has no visible properties.")).show(ui);
        return;
    }
    let copy = Button::new(tl!("Copy values")).enabled(doc.allows_copying()).show(ui).clicked();
    for (name, value) in &object.properties {
        Grid::new(COLUMNS).show(ui, |ui, _| {
            Text::new(name.clone()).show(ui);
            Text::new(value.clone()).show(ui);
        });
    }
    if copy {
        let text = object.properties.iter().map(|(n, v)| format!("{n}\t{v}")).collect::<Vec<_>>().join("\n");
        app.put_text(&text);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn revisiting_a_page_does_not_replay_an_old_click() {
        let mut app = PdfCraftApp::for_unit_tests();
        let pages = app.session.create_blank(300.0, 400.0, 2).unwrap();
        app.open_new_document("pages.pdf", pages).unwrap();
        let doc = app.session.get(app.active_ids().unwrap().1).unwrap();
        let mut inspector = Inspector { pick: Some((0, doc.edit_generation(), [12.0, 20.0])), ..Default::default() };
        inspector.request(doc, 0, &app.host, app.wake.clone());
        assert!(inspector.pick.is_some());
        inspector.request(doc, 1, &app.host, app.wake.clone());
        inspector.request(doc, 0, &app.host, app.wake.clone());
        assert!(inspector.pick.is_none());
    }
}
