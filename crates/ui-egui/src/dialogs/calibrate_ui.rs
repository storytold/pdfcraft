//! Calibrate: asks what a line drawn on the page really measures and sets the page's drawing scale from it.

use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::DialogResult;
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_engine::measure::{
    Scale,
    length::{LengthError, parse_length},
};

use crate::measure_ui::{self, Tool};
use crate::{PdfCraftApp, QuickTool};

const KEY: &str = "measure.calibrate";
const REAL: &str = "real";

/// One `unit` in millimetres, for the units a length can be typed in and the display units.
fn millimetres(unit: &str) -> Option<f64> {
    Some(match unit.trim() {
        "pt" => 25.4 / 72.0,
        "mm" => 1.0,
        "cm" => 10.0,
        "m" => 1e3,
        "km" => 1e6,
        "in" => 25.4,
        "ft" => 304.8,
        "yd" => 914.4,
        "mi" => 1_609_344.0,
        _ => return None,
    })
}

/// The drawing scale that makes a line `points` long measure `real` `unit`, as "1:N" to read, N to two decimals (four
/// below 1:10).
fn scale_text(points: f64, real: f64, unit: &str) -> Option<String> {
    let n = real * millimetres(unit)? / (points * 25.4 / 72.0);
    let places = if n < 10.0 { 1e4 } else { 1e2 };
    let shown = (n * places).round() / places;
    (shown.is_finite() && shown > 0.0).then(|| measure_ui::format_ratio(shown))
}

/// The typed length and its unit when they make a scale for a line `points` long, or what to say about them.
fn answer(fields: &DialogFields, points: f64, unit: &str) -> Result<(f64, String), (Tone, String)> {
    // The panel's unit is free text, which may be none a scale can have.
    let plain = Scale::new(1.0, unit, 0).is_ok();
    let with_unit = || tl!("Type a length with its unit, such as 4.2 m or 4'-7 1/2\".").to_owned();
    match parse_length(fields.text(REAL).unwrap_or_default()) {
        Ok(typed) if typed.unit.is_none() && !plain => Err((Tone::Bad, with_unit())),
        Ok(typed) => {
            let unit = typed.unit.map_or(unit, |u| u.label()).to_owned();
            Scale::new(typed.value / points, &unit, 0).map_err(|e| (Tone::Bad, e.to_string()))?;
            Ok((typed.value, unit))
        }
        Err(LengthError::Empty) if plain => {
            Err((Tone::Neutral, crate::i18n::fmt(tl!("Type a length such as 4.2 m or 4'-7 1/2\". A plain number is in {unit}."), &[("unit", unit)])))
        }
        Err(LengthError::Empty) => Err((Tone::Neutral, with_unit())),
        Err(e) => Err((Tone::Bad, e.to_string())),
    }
}

fn dialog<'a>(fields: &'a mut DialogFields, points: f64, paper: &str, unit: &str) -> ParamDialog<'a> {
    let answer = answer(fields, points, unit);
    let ready = answer.is_ok();
    let below = match answer {
        Ok((real, unit)) => {
            scale_text(points, real, &unit).map(|n| (Tone::Neutral, crate::i18n::fmt(tl!("Drawing scale: {ratio}"), &[("ratio", &n)])))
        }
        Err(said) => Some(said),
    };
    let params = vec![Param::read_only_text("paper", tl!("On paper"), paper.to_owned()), Param::new(REAL, tl!("Real length"), ParamKind::text(""))];
    ParamDialog::new(KEY, tl!("Calibrate"), params).values(Bind::bound(fields)).ok_label(tl!("Set scale").into()).ok_enabled(ready).below(
        move |ui, _| {
            if let Some((tone, line)) = &below {
                Text::new(line.clone()).tone(*tone).show(ui);
            }
        },
    )
}

impl PdfCraftApp {
    /// Opens the dialog for a line just drawn with Calibrate, and applies its answer.
    pub(crate) fn calibrate_pass(&mut self, ctx: &egui::Context) {
        let active = self.active_ids().map(|(index, _)| index);
        for index in 0..self.views.len() {
            let Some(line) = &self.views[index].session.measure.calibrated else { continue };
            match line.dialog {
                None if active == Some(index) => self.open_calibrate(ctx, index),
                None => {}
                // Its answer is applied to the document in front.
                Some(id) if active == Some(index) => match self.dialogs.take_by_id::<HostedParamDialog>(id) {
                    Some(DialogResult::Ok(result)) => self.finish_calibrate(ctx, index, &result.fields),
                    Some(_) => self.views[index].session.measure.drop_calibrated(),
                    None => {}
                },
                Some(_) => {}
            }
        }
    }

    fn open_calibrate(&mut self, ctx: &egui::Context, index: usize) {
        let units = self.units;
        let doc = self.session.get(self.views[index].id);
        let measure = &mut self.views[index].session.measure;
        let (Some(doc), Some(mut line)) = (doc, measure.calibrated.clone()) else { return };
        let refused = if !doc.allows_annotation() {
            Some("This document doesn't allow its drawing scale to be changed.")
        } else if !measure.scales(&line) {
            Some("The line is outside the viewport rectangle set in the Measure panel, so it can't set that scale.")
        } else {
            None
        };
        if let Some(why) = refused {
            measure.drop_calibrated();
            self.notify_tr(why);
            return;
        }
        line.unit = measure.calibration_unit(doc, &line, units);
        let (points, unit) = (line.points, line.unit.clone());
        let paper = format!("{:.*} {}", units.decimals(), points * units.per_point(), units.label());
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| dialog(fields, points, &paper, &unit));
        line.dialog = Some(super::host::open(self, dialog));
        self.views[index].session.measure.calibrated = Some(line);
    }

    /// Sets the scale of the line's page, and once it is set goes on to measure with it.
    fn finish_calibrate(&mut self, ctx: &egui::Context, index: usize, fields: &DialogFields) {
        let units = self.units;
        let session = &mut self.views[index].session;
        let Some(line) = session.measure.calibrated.clone() else { return };
        session.measure.drop_calibrated();
        let Some(doc) = self.session.get(self.views[index].id) else { return };
        if doc.edit_generation() != line.generation {
            self.notify_tr("The document changed while the dialog was open, so nothing was changed. Calibrate again.");
            return;
        }
        let (Some(info), Ok(real)) = (doc.info.pages.get(line.page), answer(fields, line.points, &line.unit)) else { return };
        match self.views[index].session.measure.calibration_edit(doc, info, &line, real.clone(), units) {
            Ok(edit) => {
                // A refused edit says why itself, and leaves the tool and the panel as they were.
                if self.apply_edit(ctx, edit) {
                    let measure = &mut self.views[index].session.measure;
                    measure.error = None;
                    measure.fill_calibrated(&line, real, units);
                    self.quick_tool = QuickTool::Measure(Tool::Distance);
                }
            }
            Err(e) => self.notify_error(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_length_reads_as_the_scale_it_makes() {
        // 100 mm on paper.
        let points = 100.0 * 72.0 / 25.4;
        let scale = |text: &str, unit: &str| {
            let mut fields = DialogFields::new();
            fields.set(REAL, text.to_owned());
            let (real, unit) = answer(&fields, points, unit).ok()?;
            scale_text(points, real, &unit)
        };
        assert_eq!(scale("10 m", "in").as_deref(), Some("1:100"));
        assert_eq!(scale("5000", "mm").as_deref(), Some("1:50"), "a plain number is in the scale's unit");
        assert_eq!(scale("4'-7 1/2\"", "m").as_deref(), Some("1:14.1"));
        assert_eq!(scale("20 mm", "m").as_deref(), Some("1:0.2"));
        assert_eq!(scale("100 mm", "pt").as_deref(), Some("1:1"));
        assert_eq!(scale("2834.64567", "pt").as_deref(), Some("1:10"));
        assert_eq!(scale("12", "px"), None, "a unit of its own has no 1:N");
        // A unit no scale can have: only a length with its own unit will do.
        assert_eq!((scale("5", ""), scale("5 m", "")), (None, Some("1:50".to_owned())));
        for bad in ["", "long", "0", "-3 m"] {
            assert!(scale(bad, "m").is_none(), "{bad:?}");
        }
    }
}
