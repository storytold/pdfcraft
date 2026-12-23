//! The panel body: the options, the ink list with coverage under the pointer, and the total area coverage limit.

use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::text::NumberField;
use pdfcraft_render::{Separations, Simulation};

use super::OutputPreview;

/// Draw the panel for `current` (the page being looked at).
pub(crate) fn panel(ui: &mut egui::Ui, state: &mut OutputPreview, current: usize) {
    Checkbox::new(Bind::bound(&mut state.overprint)).label(tl!("Simulate overprinting")).show(ui);
    let Some(entry) = state.pages.get(&current) else {
        let line = if state.running.is_some_and(|r| r.page == current) {
            tl!("Separating page {n}…").replace("{n}", &(current + 1).to_string())
        } else {
            String::new()
        };
        if !line.is_empty() {
            Text::new(line).shade(Shade::Muted).show(ui);
        }
        return;
    };
    let s = match &entry.result {
        Ok(s) => s.clone(),
        Err(e) => {
            Text::new(tl!("The page could not be separated: {error}").replace("{error}", e)).tone(craft::theme::variant::Tone::Bad).show(ui);
            return;
        }
    };
    simulation_line(ui, &s);
    Text::new(tl!("Plates follow the layers' default state in the file, not the layers shown in this tab.")).shade(Shade::Faint).show(ui);
    inks(ui, state, &s, current);
    totals(ui, state, current);
}

fn simulation_line(ui: &mut egui::Ui, s: &Separations) {
    let line = match &s.simulation {
        Simulation::OutputIntent { profile, .. } => tl!("Simulation: {profile}").replace("{profile}", profile),
        Simulation::DeviceFormulas => tl!("Simulation: device formulas").to_string(),
    };
    Text::new(line).shade(Shade::Muted).show(ui);
    if matches!(s.simulation, Simulation::DeviceFormulas) {
        Text::new(tl!("No usable CMYK output intent: RGB and CIE-based colours separate by the ISO 32000 device formulas."))
            .shade(Shade::Faint)
            .show(ui);
    }
}

fn inks(ui: &mut egui::Ui, state: &mut OutputPreview, s: &Separations, current: usize) {
    Text::new(tl!("Inks")).show(ui);
    let hover = state.hovered_on(current);
    for (i, ink) in s.inks.iter().enumerate() {
        let mut on = !state.hidden.contains(ink.name());
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            let [r, g, b] = ink.swatch;
            ui.painter().rect_filled(rect, 2.0, egui::Color32::from_rgb(r, g, b));
            Checkbox::new(Bind::bound(&mut on)).label(ink.name().to_owned()).show(ui);
            if let Some(tint) = hover.as_ref().and_then(|c| c.inks.get(i)) {
                Text::new(tl!("{ink}: {n}%").replace("{ink}", ink.name()).replace("{n}", &tint.round().to_string())).shade(Shade::Muted).show(ui);
            }
        });
        if on {
            state.hidden.remove(ink.name());
        } else {
            state.hidden.insert(ink.name().to_owned());
        }
    }
    if !s.unseparated.is_empty() {
        let names = s.unseparated.join(", ");
        Text::new(tl!("Too many spot inks to separate: {names}").replace("{names}", &names)).tone(craft::theme::variant::Tone::Warn).show(ui);
    }
}

fn totals(ui: &mut egui::Ui, state: &mut OutputPreview, current: usize) {
    Text::new(tl!("Total area coverage")).show(ui);
    if let Some(max) = state.max_total(current) {
        Text::new(tl!("Page maximum: {n}%").replace("{n}", &max.round().to_string())).show(ui);
    }
    match state.hovered_on(current) {
        Some(c) => {
            Text::new(tl!("Total under the pointer: {n}%").replace("{n}", &c.total.round().to_string())).show(ui);
        }
        None => {
            Text::new(tl!("Point at the page to read its ink coverage.")).shade(Shade::Faint).show(ui);
        }
    }
    Checkbox::new(Bind::bound(&mut state.warn)).label(tl!("Highlight coverage above")).show(ui);
    let mut limit = Some(f64::from(state.limit));
    let label = tl!("Highlight coverage above");
    Field::new(label.to_owned()).show(ui, |ui, _| {
        let out = NumberField::new(label.to_owned(), Bind::bound(&mut limit)).range(0.0..=400.0).step(5.0).unit("%").show(ui);
        drop(out);
    });
    if let Some(v) = limit.filter(|v| v.is_finite()) {
        state.limit = whole_limit(v);
    }
}

/// The limit is kept whole: the highlight compares whole percents, so a typed 300.4 is 300.
fn whole_limit(v: f64) -> f32 {
    v.round().clamp(0.0, 400.0) as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_typed_limit_is_kept_whole_and_in_range() {
        assert_eq!(super::whole_limit(300.4), 300.0);
        assert_eq!(super::whole_limit(300.6), 301.0);
        assert_eq!(super::whole_limit(-5.0), 0.0);
        assert_eq!(super::whole_limit(900.0), 400.0);
    }
}
