//! `doc_print`'s `report`: what the job did to the resolution it was asked for, as JSON a
//! caller or a test can assert on ([`pdfcraft_engine::print::report`]).

use pdfcraft_engine::print::report::{PrintReport, Step};
use serde_json::{Value, json};

/// A resolution to a tenth of a dpi, rounded down, so a lowered one never reads as asked.
fn dpi(v: f64) -> f64 {
    (v * 10.0).floor() / 10.0
}

/// `report` as JSON. Pages and sheets count from 1. `lowered` is true when a picture is at less
/// than asked or a sheet kept vectors it was to lose: what the Print dialog tells a person.
pub(crate) fn report_json(report: &PrintReport) -> Value {
    let pictures: Vec<Value> = report
        .pictures
        .iter()
        .map(|p| {
            let mut v = json!({
                "step": p.step.keyword(),
                "asked_dpi": p.asked.map(dpi),
                "dpi": dpi(p.used),
                "lowered_by": p.lowered.map(|l| l.keyword()),
                "width": p.width,
                "height": p.height,
            });
            let at = if p.step == Step::AsImage { "page" } else { "sheet" };
            v[at] = json!(p.index.saturating_add(1));
            v
        })
        .collect();
    let kept: Vec<Value> =
        report.kept_vectors.iter().map(|k| json!({ "sheet": k.sheet.map(|s| s.saturating_add(1)), "reason": k.reason.keyword() })).collect();
    let limits: Vec<Value> = report.limits.iter().map(|l| json!({ "limit": l.kind.keyword(), "used": l.used, "max": l.limit })).collect();
    json!({
        "route": report.route.map(|r| r.keyword()),
        "lowered": report.worth_telling(),
        "lowest_dpi": report.lowest_lowered().map(dpi),
        "pictures": pictures,
        "kept_vectors": kept,
        "limits": limits,
    })
}

#[cfg(test)]
mod tests {
    use pdfcraft_engine::print::report::{KeptVectors, LimitKind, Lowered, Picture, Route, Unflattened};

    use super::*;

    /// A flattened sheet counts as a sheet from 1, a lowered resolution never rounds up to the one
    /// asked, and a sheet that kept its vectors makes the job worth telling.
    #[test]
    fn a_spooled_report_names_sheets_from_one_and_never_rounds_up() {
        let mut report = PrintReport { route: Some(Route::Spooler), ..Default::default() };
        report.pictures.push(Picture {
            step: Step::Flatten,
            index: 0,
            asked: Some(300.0),
            used: 299.96,
            lowered: Some(Lowered::SheetSide),
            width: 10,
            height: 10,
        });
        report.kept_vectors.push(KeptVectors { sheet: Some(1), reason: Unflattened::Budget });
        report.charge(LimitKind::FlattenedBytes, 7, 9);
        let v = report_json(&report);
        assert_eq!((v["route"].as_str(), v["lowered"].as_bool()), (Some("spooler"), Some(true)));
        let picture = &v["pictures"][0];
        assert!(picture["page"].is_null() && picture["sheet"] == 1, "{v}");
        assert!(picture["dpi"].as_f64() < picture["asked_dpi"].as_f64(), "{v}");
        assert_eq!((v["kept_vectors"][0]["sheet"].as_u64(), v["kept_vectors"][0]["reason"].as_str()), (Some(2), Some("budget")));
        assert!(v["limits"][0]["used"].as_u64() <= v["limits"][0]["max"].as_u64(), "{v}");
    }
}
