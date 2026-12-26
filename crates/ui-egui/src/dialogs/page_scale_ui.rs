//! Organize ▸ Scale pages: the contents of chosen pages are scaled to a paper size, fitted inside it or filling it
//! (`Edit::ScalePages`, the `page_scale` tool). Sizes are in points in the rows, shown in the preferences' unit.

use craft::pages::PageScope;
use craft::pages::ui::{PageRangeChoices, PageRangeOptions};
use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::dialog::dialog_id;
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, NumberUnit, Param, ParamDialog, ParamKind};
use craft::ui::pickers::Select;
use pdfcraft_engine::print::PAPERS;
use pdfcraft_engine::{Edit, ScaleMode, ScaleOrientation, ScaleRequest};

use crate::PdfCraftApp;
use crate::pageboxes::{unit_id, unit_kind};
use crate::units::Unit;

/// The dialog's key, and the command that opens it.
const KEY: &str = "page.scale";

/// The row of the paper list that leaves the size as typed.
const CUSTOM: &str = "custom";

/// A size is a paper of the list when it matches one to this many points, either way up.
const SAME_PAPER: f64 = 0.5;

/// The paper the size is, or [`CUSTOM`].
fn paper_of(width: f64, height: f64) -> &'static str {
    let near = |a: f64, b: f64| (a - b).abs() < SAME_PAPER;
    PAPERS.iter().find(|(_, (w, h))| (near(width, *w) && near(height, *h)) || (near(width, *h) && near(height, *w))).map_or(CUSTOM, |(name, _)| name)
}

/// The paper list as a row: picking one sets the width and height (portrait) beside it.
fn paper_row() -> Param {
    Param::custom("paper", tl!("Paper size"), |ui, fields, _| {
        let (w, h) = (fields.number("width").unwrap_or(0.0), fields.number("height").unwrap_or(0.0));
        let mut entries: Vec<Entry<String>> = PAPERS.iter().map(|(name, _)| Entry::new((*name).to_string(), tl!(name).to_string())).collect();
        entries.push(Entry::new(CUSTOM.to_string(), tl!("Custom").to_string()));
        // Custom, once picked, stays shown though the size still matches a paper, until a paper is picked.
        let shown = if fields.text("paper") == Some(CUSTOM) { CUSTOM } else { paper_of(w, h) };
        let picked = Select::new(tl!("Paper size"), Bind::given(shown.to_string()), &entries).show(ui);
        if let Some(name) = picked.value() {
            if name == CUSTOM {
                fields.set("paper", CUSTOM);
            } else if let Some((_, (pw, ph))) = PAPERS.iter().find(|(n, _)| n == name) {
                fields.remove("paper");
                fields.set("width", *pw);
                fields.set("height", *ph);
            }
        }
        picked.response
    })
}

/// The rows of the dialog for a document of `count` pages with `current` on screen.
fn params(count: usize, current: usize) -> Vec<Param> {
    let units: Vec<NumberUnit> = Unit::ALL.iter().map(|u| NumberUnit::new(unit_id(*u), unit_kind(*u), u.label(), 1.0 / u.per_point())).collect();
    let unit_choices = Unit::ALL.iter().map(|u| (unit_id(*u).to_string(), u.label().into())).collect();
    let modes = vec![
        ("fit".to_string(), tl!("Fit: show the whole page inside the size").into()),
        ("fill".to_string(), tl!("Fill: cover the size, hiding what overflows").into()),
    ];
    let mut rows = vec![paper_row(), Param::new("unit", tl!("Units"), ParamKind::choice(unit_choices, Some(unit_id(Unit::Inches).to_string())))];
    for (key, label) in [("width", tl!("Width")), ("height", tl!("Height"))] {
        rows.push(Param::number_in_units(key, label, 0.0, 1.0, 3, "unit", units.clone()).bounds(Some(0.0), None));
    }
    rows.push(Param::new("mode", tl!("Scaling"), ParamKind::choice(modes, Some("fit".to_string()))));
    rows.push(Param::new("match", tl!("Match each page's orientation"), ParamKind::bool(true)));
    rows.push(PageRangeOptions::param("range", tl!("Pages"), count, current, PageRangeChoices::SelectedFromTo));
    rows
}

/// The request the rows make, or why there is none: the engine's own refusal of the size, in its words.
fn request_of(fields: &DialogFields) -> Result<ScaleRequest, String> {
    let (Some(width), Some(height)) = (fields.number("width"), fields.number("height")) else {
        return Err(tl!("Enter a width and a height.").to_owned());
    };
    let request = ScaleRequest {
        width,
        height,
        mode: if fields.text("mode") == Some("fill") { ScaleMode::Fill } else { ScaleMode::Fit },
        orientation: if fields.bool("match").unwrap_or(true) { ScaleOrientation::Match } else { ScaleOrientation::Exact },
        shared: Default::default(),
    };
    request.check().map(|()| request).map_err(|e| e.to_string())
}

/// What stops OK, if anything: no pages, or no size the engine takes.
fn refusal(fields: &DialogFields, count: usize, current: usize, selection: &[usize]) -> Option<String> {
    let pages = PageRangeOptions::value(fields, "range").map_or(0, |r| r.pages(count, current, selection).len());
    if pages == 0 {
        return Some(tl!("Choose at least one page.").to_owned());
    }
    request_of(fields).err()
}

impl PdfCraftApp {
    /// Opens Scale pages over the active document, on the selected pages when there are any, else on all.
    pub(crate) fn open_page_scale(&mut self, ctx: &egui::Context) {
        let Some((i, id)) = self.active_ids() else { return };
        let count = self.session.get(id).map_or(1, |d| d.info.pages.len());
        let current = self.views[i].current();
        let selection = self.views[i].target_pages();
        let scope = if self.views[i].selected.items.is_empty() { PageScope::All } else { PageScope::Selection };
        let (w, h) = self.blank_paper.points();
        let mut fields = DialogFields::new();
        fields.set("unit", unit_id(self.units));
        fields.set("width", w);
        fields.set("height", h);
        fields.set("range", PageRangeOptions::field_value(&craft::pages::PageRange { scope, ..Default::default() }));
        let dialog = HostedParamDialog::new(ctx, KEY, fields, move |fields| {
            let reason = refusal(fields, count, current, &selection);
            let shown = reason.clone();
            let mut dialog = ParamDialog::new(KEY, tl!("Scale Pages"), params(count, current))
                .values(Bind::bound(fields))
                .ok_label(tl!("Scale").into())
                .ok_enabled(reason.is_none())
                .shaped(|dialog| dialog.resizable(true))
                .below(move |ui, _| {
                    match &shown {
                        Some(line) => Text::new(line.clone()).tone(Tone::Bad).show(ui),
                        None => Text::new(tl!("Comments, links and measurements move with the content; geospatial measurements do not. What Fill hides stays in the file.")).show(ui),
                    };
                });
            if let Some(reason) = reason {
                dialog = dialog.ok_reason(reason.into());
            }
            dialog
        });
        self.page_scale_doc = Some(id);
        crate::dialogs::host::open(self, dialog);
    }

    /// Scales the pages when the dialog was answered with OK.
    pub(crate) fn page_scale_pass(&mut self, ctx: &egui::Context) {
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let Some(opened) = self.page_scale_doc.take() else { return };
        let Some((i, id)) = self.active_ids().filter(|(_, id)| *id == opened) else {
            self.notify_tr("Another document came to the front while Scale pages was open, so nothing was scaled. Open Scale pages again.");
            return;
        };
        let (Ok(request), Some(range)) = (request_of(&result.fields), PageRangeOptions::value(&result.fields, "range")) else { return };
        // A shared-scale question waiting on its answer is kept, so this scaling is refused whether or not it would ask.
        if self.page_scale_shared_waits() {
            return;
        }
        let count = self.session.get(id).map_or(0, |d| d.info.pages.len());
        let pages = range.pages(count, self.views[i].current(), &self.views[i].target_pages());
        // A measuring scale pages left as they are also use: ask what the scaled pages use.
        let shared = self.session.get(id).and_then(|d| d.shared_scales(&pages, &request).ok()).unwrap_or_default();
        if !shared.is_empty() {
            let generation = self.session.get(id).map_or(0, |d| d.edit_generation());
            self.open_page_scale_shared(ctx, crate::dialogs::page_scale_shared_ui::Pending { doc: id, generation, pages, request, shared });
            return;
        }
        self.scale_pages_and_tell(ctx, id, pages, request);
    }

    /// Scales `pages` of the active document `id`, and tells the user what the scaling left behind
    /// (the repairs it recorded), which otherwise show only in Document properties.
    pub(crate) fn scale_pages_and_tell(&mut self, ctx: &egui::Context, id: pdfcraft_engine::DocId, pages: Vec<usize>, request: ScaleRequest) {
        let before = self.session.get(id).map_or(0, |d| d.repair_log().len());
        if !self.apply_edit(ctx, Edit::ScalePages { pages, request }) {
            return;
        }
        let left: Vec<String> = self.session.get(id).map(|d| d.repair_log().into_iter().skip(before).collect()).unwrap_or_default();
        if !left.is_empty() {
            self.notify_error(left.join("\n"));
        }
    }
}
