//! What a finished print says about its resolution: the clause added to its notice when a page
//! printed at less than asked, or a sheet kept transparency it was to lose.

use pdfcraft_engine::print::report::{Lowered, PrintReport, Unflattened};

/// The clause to add to a print's notice, `None` when nothing was lowered or kept. It names the
/// lowest resolution used, the limit that set it and, where there is one, what to do instead.
pub(crate) fn report_notice(report: &PrintReport) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(part) = lowered_part(report) {
        parts.push(part);
    }
    if let Some(part) = kept_part(report) {
        parts.push(part);
    }
    (!parts.is_empty()).then(|| format!(" ({})", parts.join("; ")))
}

/// "{n} at {dpi} dpi: {why}", for the pictures drawn at less than asked; the reason is the one
/// that set the lowest.
fn lowered_part(report: &PrintReport) -> Option<String> {
    let lowest = report.lowered().min_by(|a, b| a.used.total_cmp(&b.used))?;
    let why = match lowest.lowered? {
        Lowered::Permission => tl!("the document allows only low-resolution printing"),
        Lowered::Renderer => tl!("the largest size they can be drawn at"),
        Lowered::SheetPixels | Lowered::SheetSide => tl!("the largest a sheet can be flattened at"),
        Lowered::SheetCount => tl!("as long browser prints are; print fewer sheets at a time for more"),
        _ => tl!("lowered to fit"),
    };
    let n = report.lowered().count().to_string();
    let dpi = format!("{}", (lowest.used * 10.0).floor() / 10.0);
    Some(crate::i18n::fmt(tl!("{n} at {dpi} dpi: {why}"), &[("n", &n), ("dpi", &dpi), ("why", why)]))
}

/// "{n} kept their transparency: {why}", for the sheets that were to be flattened and weren't.
fn kept_part(report: &PrintReport) -> Option<String> {
    let first = report.kept_vectors.first()?;
    let why = match first.reason {
        Unflattened::Budget => tl!("the job's flattened pictures reached their limit; print fewer pages at a time"),
        _ => tl!("they could not be flattened"),
    };
    // A reason that covers every sheet has no count of its own.
    if first.sheet.is_none() {
        return Some(crate::i18n::fmt(tl!("the sheets kept their transparency: {why}"), &[("why", why)]));
    }
    let n = report.kept_vectors.iter().filter(|k| k.sheet.is_some()).count().to_string();
    Some(crate::i18n::fmt(tl!("{n} kept their transparency: {why}"), &[("n", &n), ("why", why)]))
}

#[cfg(test)]
mod tests {
    use pdfcraft_engine::print::report::{KeptVectors, Picture, Step};

    use super::*;

    fn picture(index: usize, used: f64, lowered: Option<Lowered>) -> Picture {
        Picture { step: Step::Flatten, index, asked: Some(300.0), used, lowered, width: 10, height: 10 }
    }

    #[test]
    fn a_job_drawn_as_asked_adds_nothing() {
        let report = PrintReport { pictures: vec![picture(0, 300.0, None)], ..PrintReport::default() };
        assert_eq!(report_notice(&report), None);
    }

    #[test]
    fn the_notice_names_the_lowest_resolution_and_its_limit_and_the_sheets_kept() {
        let report = PrintReport {
            pictures: vec![picture(0, 210.5, Some(Lowered::SheetSide)), picture(1, 300.0, None), picture(2, 149.99, Some(Lowered::SheetPixels))],
            kept_vectors: vec![
                KeptVectors { sheet: Some(3), reason: Unflattened::Budget },
                KeptVectors { sheet: Some(4), reason: Unflattened::Budget },
            ],
            ..PrintReport::default()
        };
        assert_eq!(
            report_notice(&report).as_deref(),
            Some(
                " (2 at 149.9 dpi: the largest a sheet can be flattened at; 2 kept their transparency: the job's flattened pictures reached their limit; print fewer pages at a time)"
            )
        );
        let failed = PrintReport { kept_vectors: vec![KeptVectors { sheet: None, reason: Unflattened::CopyFailed }], ..PrintReport::default() };
        assert_eq!(report_notice(&failed).as_deref(), Some(" (the sheets kept their transparency: they could not be flattened)"));
    }
}
