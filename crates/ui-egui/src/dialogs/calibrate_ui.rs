//! Calibrate: asks what a line drawn on the page really measures and sets the page's drawing scale from it.

use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::DialogResult;
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_engine::measure::length::{LengthError, parse_length};

use crate::measure_ui::{self, CalibratedLine, Tool};
use crate::{PdfCraftApp, QuickTool};

const KEY: &str = "measure.calibrate";
const REAL: &str = "real";

/// What was typed for the line: its length and unit, a plain number being in `unit`.
fn real_length(fields: &DialogFields, unit: &str) -> Result<(f64, String), LengthError> {
    let typed = parse_length(fields.text(REAL).unwrap_or_default())?;
    Ok((typed.value, typed.unit.map_or(unit, |u| u.label()).to_owned()))
}

/// One `unit` in millimetres, for the units a length can be typed in.
fn millimetres(unit: &str) -> Option<f64> {
    Some(match unit.trim() {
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

fn dialog<'a>(fields: &'a mut DialogFields, points: f64, paper: &str, unit: &str) -> ParamDialog<'a> {
    let real = real_length(fields, unit);
    let ready = real.is_ok();
    let below = match &real {
        Ok((real, unit)) => scale_text(points, *real, unit).map(|n| Ok(crate::i18n::fmt(tl!("Drawing scale: {ratio}"), &[("ratio", &n)]))),
        Err(LengthError::Empty) => {
            Some(Ok(crate::i18n::fmt(tl!("Type a length such as 4.2 m or 4'-7 1/2\". A plain number is in {unit}."), &[("unit", unit)])))
        }
        Err(e) => Some(Err(e.to_string())),
    };
    let params = vec![Param::read_only_text("paper", tl!("On paper"), paper.to_owned()), Param::new(REAL, tl!("Real length"), ParamKind::text(""))];
    ParamDialog::new(KEY, tl!("Calibrate"), params).values(Bind::bound(fields)).ok_label(tl!("Set scale").into()).ok_enabled(ready).below(
        move |ui, _| match &below {
            Some(Ok(line)) => {
                Text::new(line.clone()).shade(Shade::Muted).show(ui);
            }
            Some(Err(line)) => {
                Text::new(line.clone()).tone(Tone::Bad).show(ui);
            }
            None => {}
        },
    )
}

impl PdfCraftApp {
    /// Opens the dialog for a line just drawn with Calibrate, and applies its answer.
    pub(crate) fn calibrate_pass(&mut self, ctx: &egui::Context) {
        let active = self.active_ids().map(|(index, _)| index);
        for index in 0..self.views.len() {
            let Some(line) = self.views[index].session.measure.calibrated else { continue };
            match line.dialog {
                None if active == Some(index) => self.open_calibrate(ctx, index, line),
                None => {}
                Some(id) => match self.dialogs.take_by_id::<HostedParamDialog>(id) {
                    Some(DialogResult::Ok(result)) => {
                        self.views[index].session.measure.calibrated = None;
                        self.finish_calibrate(index, line, &result.fields);
                    }
                    Some(_) => self.views[index].session.measure.calibrated = None,
                    None => {}
                },
            }
        }
    }

    fn open_calibrate(&mut self, ctx: &egui::Context, index: usize, line: CalibratedLine) {
        if !self.session.get(self.views[index].id).is_some_and(|doc| doc.allows_annotation()) {
            self.views[index].session.measure.calibrated = None;
            self.notify_tr("This document doesn't allow its drawing scale to be changed.");
            return;
        }
        let units = self.units;
        let paper = format!("{:.*} {}", units.decimals(), line.points * units.per_point(), units.label());
        let unit = self.views[index].session.measure.unit.clone();
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| dialog(fields, line.points, &paper, &unit));
        let id = super::host::open(self, dialog);
        self.views[index].session.measure.calibrated = Some(CalibratedLine { dialog: Some(id), ..line });
    }

    /// Sets the scale of the line's page, and goes on to measure with it.
    fn finish_calibrate(&mut self, index: usize, line: CalibratedLine, fields: &DialogFields) {
        let units = self.units;
        let Some(doc) = self.session.get(self.views[index].id) else { return };
        if doc.edit_generation() != line.generation {
            self.notify_tr("The document changed while the dialog was open, so nothing was changed. Calibrate again.");
            return;
        }
        let Some(info) = doc.info.pages.get(line.page) else { return };
        let session = &mut self.views[index].session;
        let Ok((real, unit)) = real_length(fields, &session.measure.unit) else { return };
        match measure_ui::calibrate(doc, &mut session.measure, info, line, (real, &unit), units) {
            Ok(edit) => {
                session.measure.error = None;
                session.pending_edit = Some(edit);
                self.quick_tool = QuickTool::Measure(Tool::Distance);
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
            let (real, unit) = real_length(&fields, unit).ok()?;
            scale_text(points, real, &unit)
        };
        assert_eq!(scale("10 m", "in").as_deref(), Some("1:100"));
        assert_eq!(scale("5000", "mm").as_deref(), Some("1:50"), "a plain number is in the scale's unit");
        assert_eq!(scale("4'-7 1/2\"", "m").as_deref(), Some("1:14.1"));
        assert_eq!(scale("20 mm", "m").as_deref(), Some("1:0.2"));
        assert_eq!(scale("12", "px"), None, "a unit of its own has no 1:N");
        for bad in ["", "long", "0", "-3 m"] {
            assert!(scale(bad, "m").is_none(), "{bad:?}");
        }
    }
}
