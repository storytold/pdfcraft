//! The Measurements panel: every saved measurement in the document, with filters by kind and totals per kind and
//! unit. Activating a row goes to the measurement, selects its annotation and makes it the Measure tool's reading.

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, CollectionEvent, Entry, SelectMode, Show as _, ShowCollection as _};
use craft::ui::list::{List, ListRow};
use craft::ui::notices::Notice;
use craft::ui::primitives::IconSpec;
use pdfcraft_engine::measure::{Kind, Listing, Measurement};

use super::right::PanelResult;
use super::{Nav, empty_state};
use crate::PdfCraftApp;

/// Which kinds the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Only(Kind),
}

impl Filter {
    fn keeps(self, kind: Kind) -> bool {
        match self {
            Self::All => true,
            Self::Only(k) => k == kind,
        }
    }
}

/// The rows shown, as positions in the listing.
struct Shown<'a>(&'a [usize]);

impl DisplayOrder<usize> for Shown<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        self.0.get(at).copied().unwrap_or(usize::MAX)
    }
}

impl ItemSource<usize> for Shown<'_> {}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Distance => "Distance",
        Kind::Perimeter => "Perimeter",
        Kind::Area => "Area",
    }
}

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Perimeter => "spline",
        Kind::Distance | Kind::Area => "ruler",
    }
}

/// Show the Measurements panel for the active document.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) -> PanelResult {
    let mut result = PanelResult::default();
    let Some((index, id)) = app.active_ids() else { return result };
    let Some(doc) = app.session.get(id) else { return result };
    let Some(view) = app.views.get_mut(index) else { return result };
    let (picked, export) = {
        let listing = match crate::measure_ui::listing(&mut view.session.measure, doc) {
            Ok(listing) => listing,
            Err(e) => {
                Notice::new(Tone::Bad, e.clone()).show(ui);
                return result;
            }
        };
        // A listing cut short before its first measurement is not an empty document: `list` says it was cut.
        if listing.measurements.is_empty() && listing.unsupported.is_empty() && !listing.truncated {
            empty_state(ui, "ruler", tl!("This document has no measurements."));
            return result;
        }
        let picked = list(ui, doc, listing);
        let export = !listing.measurements.is_empty() && Button::new(tl!("Export measurements as CSV").to_string()).show(ui).clicked();
        (picked, export)
    };
    if let Some(at) = picked
        && let Ok(listing) = crate::measure_ui::listing(&mut view.session.measure, doc)
        && let Some(m) = listing.measurements.get(at).cloned()
    {
        let rotation = doc.info.pages.get(m.page).map_or(0, |p| p.rotation);
        result.nav = Some(match doc.info.annotations.iter().find(|a| a.page == m.page && a.index == m.index) {
            Some(a) => Nav::Flash(m.page, a.shown_rect(rotation)),
            None => Nav::Page(m.page),
        });
        view.session.comments.select_only((m.page, m.index));
        crate::measure_ui::show_saved(&mut view.session.measure, &m);
    }
    if export {
        crate::measure_ui::export_csv(app);
    }
    result
}

/// Filters, totals, notices and the rows; the listing position of the row picked.
fn list(ui: &mut egui::Ui, doc: &pdfcraft_engine::Document, listing: &Listing) -> Option<usize> {
    let count = |kind: Kind| listing.measurements.iter().filter(|m| m.reading.kind == kind).count();
    let filter_id = egui::Id::unique("pdfcraft-measurement-filter");
    let mut filter: Filter = ui.data(|d| d.get_temp(filter_id)).unwrap_or_default();
    if let Filter::Only(k) = filter
        && count(k) == 0
    {
        filter = Filter::All;
    }
    let mut entries = vec![Entry::new(Filter::All, crate::i18n::fmt(tl!("All {n}"), &[("n", &listing.measurements.len().to_string())]))];
    for kind in [Kind::Distance, Kind::Perimeter, Kind::Area] {
        let n = count(kind);
        if n > 0 {
            entries.push(Entry::new(Filter::Only(kind), format!("{} {n}", tl!(kind_label(kind)))));
        }
    }
    if let Some(f) = Segmented::new(tl!("Show measurements").to_owned(), Bind::given(filter), &entries).show(ui).value().copied() {
        filter = f;
    }
    ui.data_mut(|d| d.insert_temp(filter_id, filter));
    let totals: Vec<String> = sums(listing, filter)
        .into_iter()
        .map(|(kind, unit, sum, precision, n)| {
            let precision = usize::from(precision.min(10));
            format!("{} ({n}): {sum:.precision$} {unit}", tl!(kind_label(kind)))
        })
        .collect();
    if !totals.is_empty() {
        Notice::new(Tone::Neutral, tl!("Totals").to_string()).lines(totals).show(ui);
    }
    // The reasons are shown, not only on hover, so keyboard and touch reach them.
    if !listing.unsupported.is_empty() {
        let reasons: Vec<String> = listing
            .unsupported
            .iter()
            .map(|u| crate::i18n::fmt(tl!("Page {page}: {reason}"), &[("page", &u.page.saturating_add(1).to_string()), ("reason", &u.reason)]))
            .collect();
        let n = listing.unsupported.len();
        let text = crate::i18n::trn(crate::i18n::current(), n as u64, "{n} measurement can't be read", "{n} measurements can't be read");
        Notice::new(Tone::Warn, text).lines(reasons).show(ui);
    }
    if listing.truncated {
        Notice::new(Tone::Neutral, tl!("Some measurements are not listed: the document has too many.").to_string()).show(ui);
    }
    let shown: Vec<usize> = listing.measurements.iter().enumerate().filter(|(_, m)| filter.keeps(m.reading.kind)).map(|(i, _)| i).collect();
    if shown.is_empty() {
        return None;
    }
    let mut selection = Selection::default();
    let out = List::new(tl!("Measurements").to_string())
        .select(SelectMode::Single)
        .selection(Bind::bound(&mut selection))
        .natural_height(true)
        .show_items(ui, &Shown(&shown), &mut |&at, _| match listing.measurements.get(at) {
            Some(m) => row(doc, m),
            None => ListRow::new(""),
        });
    // Only the pass's own pick counts; a drained event list is empty on a second pass.
    let picked = out.events.iter().find_map(|e| match e {
        CollectionEvent::Activate(at) => Some(*at),
        CollectionEvent::Column(_) => None,
        _ => selection.lead,
    });
    picked.filter(|at| *at < listing.measurements.len())
}

/// A row: value and label, then page, kind, scale and author, all in the row's accessible name.
fn row(doc: &pdfcraft_engine::Document, m: &Measurement) -> ListRow<'static> {
    let value = if m.label.is_empty() { m.reading.label.clone() } else { format!("{} — {}", m.reading.label, m.label) };
    let n = m.page.saturating_add(1).to_string();
    let page = match doc.info.pages.get(m.page).map(|p| p.label.as_str()).filter(|l| !l.is_empty() && *l != n) {
        Some(label) => crate::i18n::fmt(tl!("Page {n} ({label})"), &[("n", &n), ("label", label)]),
        None => crate::i18n::fmt(tl!("Page {n}"), &[("n", &n)]),
    };
    let mut details = vec![page, tl!(kind_label(m.reading.kind)).to_string()];
    if !m.scale.ratio.is_empty() {
        details.push(m.scale.ratio.clone());
    }
    if !m.author.is_empty() {
        details.push(m.author.clone());
    }
    ListRow::new(value).icon(IconSpec::svg(IconId::new(kind_icon(m.reading.kind)))).detail(details.join("  ·  "))
}

/// One total per kind and unit, as the measurements' own scales give them: (kind, unit, sum, precision, count).
fn sums(listing: &Listing, filter: Filter) -> Vec<(Kind, String, f64, u8, usize)> {
    // Groups are found through a map, so a document with many distinct units stays linear per frame.
    let mut out: Vec<(Kind, String, f64, u8, usize)> = Vec::new();
    let mut at: std::collections::HashMap<(u8, &str), usize> = std::collections::HashMap::new();
    for m in listing.measurements.iter().filter(|m| filter.keeps(m.reading.kind) && m.reading.value.is_finite()) {
        let key = (kind_key(m.reading.kind), m.reading.unit.as_str());
        match at.get(&key).and_then(|&i| out.get_mut(i)) {
            Some((_, _, sum, precision, n)) => {
                *sum += m.reading.value;
                *precision = (*precision).max(m.scale.precision);
                *n = n.saturating_add(1);
            }
            None => {
                at.insert(key, out.len());
                out.push((m.reading.kind, m.reading.unit.clone(), m.reading.value, m.scale.precision, 1));
            }
        }
    }
    out.retain(|(_, _, sum, _, _)| sum.is_finite());
    out
}

fn kind_key(kind: Kind) -> u8 {
    match kind {
        Kind::Distance => 0,
        Kind::Perimeter => 1,
        Kind::Area => 2,
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_engine::measure::{Reading, Scale};

    use super::*;

    fn measurement(kind: Kind, value: f64, unit: &str) -> Measurement {
        Measurement {
            page: 0,
            index: 0,
            id: String::new(),
            author: String::new(),
            label: String::new(),
            points: Vec::new(),
            scale: Scale::default(),
            reading: Reading {
                kind,
                value,
                unit: unit.into(),
                label: format!("{value} {unit}"),
                delta_x: 0.0,
                delta_y: 0.0,
                angle: 0.0,
                length: 0.0,
                area: 0.0,
            },
        }
    }

    #[test]
    fn totals_add_up_per_kind_and_unit() {
        let listing = Listing {
            measurements: vec![
                measurement(Kind::Distance, 1.5, "m"),
                measurement(Kind::Distance, 2.0, "m"),
                measurement(Kind::Distance, 3.0, "ft"),
                measurement(Kind::Area, 4.0, "m²"),
            ],
            ..Default::default()
        };
        let all = sums(&listing, Filter::All);
        assert_eq!(all.len(), 3, "metres and feet stay apart");
        let metres = all.iter().find(|(k, u, ..)| *k == Kind::Distance && u == "m").unwrap();
        assert!((metres.2 - 3.5).abs() < 1e-9);
        assert_eq!(sums(&listing, Filter::Only(Kind::Area)).len(), 1);
    }

    #[test]
    fn totals_skip_values_that_are_not_finite() {
        let listing = Listing {
            measurements: vec![
                measurement(Kind::Distance, f64::NAN, "m"),
                measurement(Kind::Distance, f64::MAX, "in"),
                measurement(Kind::Distance, f64::MAX, "in"),
            ],
            ..Default::default()
        };
        assert!(sums(&listing, Filter::All).is_empty());
    }
}
