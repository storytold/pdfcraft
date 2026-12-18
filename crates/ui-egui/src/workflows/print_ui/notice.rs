//! What a finished print says about its resolution: the clause added to its notice when a page
//! printed at less than asked, or a sheet kept transparency it was to lose.

use pdfcraft_engine::print::report::{Lowered, PrintReport, Step, Unflattened};

use crate::i18n::{current, fmt, trn};

/// The clause to add to a print's notice, `None` when nothing was lowered or kept. It names the
/// lowest resolution used, the limit that set it and, where there is one, what to do instead.
pub(crate) fn report_notice(report: &PrintReport) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(part) = lowered_part(report) {
        parts.push(part);
    }
    parts.extend(kept_parts(report));
    (!parts.is_empty()).then(|| format!(" {}", fmt(tl!("({details})"), &[("details", &parts.join(" "))])))
}

/// How many pictures of the lowest one's step printed at less than asked, the lowest resolution,
/// and the limit that set it. One job lowers pictures in one step only: pages printed as images
/// have no transparency left to flatten.
fn lowered_part(report: &PrintReport) -> Option<String> {
    let lowest = report.lowered().min_by(|a, b| a.used.total_cmp(&b.used))?;
    let why = match lowest.lowered? {
        Lowered::Permission => tl!("The document allows only low-resolution printing."),
        Lowered::Renderer => tl!("That is the most that can be drawn for a page this size."),
        Lowered::SheetPixels | Lowered::SheetSide => tl!("That is the most a sheet this size can be flattened at."),
        Lowered::SheetCount => tl!("Browser prints of many sheets use less; print fewer sheets at a time for more."),
        _ => tl!("A limit on this print lowered it."),
    };
    let n = report.lowered().filter(|p| p.step == lowest.step).count() as u64;
    let counted = if lowest.step == Step::AsImage {
        trn(
            current(),
            n,
            "{n} page printed at less than the resolution asked, the lowest at {dpi} dpi.",
            "{n} pages printed at less than the resolution asked, the lowest at {dpi} dpi.",
        )
    } else {
        trn(
            current(),
            n,
            "{n} sheet printed at less than the resolution asked, the lowest at {dpi} dpi.",
            "{n} sheets printed at less than the resolution asked, the lowest at {dpi} dpi.",
        )
    };
    let dpi = format!("{}", (lowest.used * 10.0).floor() / 10.0);
    Some(format!("{} {why}", fmt(&counted, &[("dpi", &dpi)])))
}

/// One sentence pair per reason sheets kept their transparency, in the order the job met them:
/// how many (or all), and why.
fn kept_parts(report: &PrintReport) -> Vec<String> {
    let mut parts = Vec::new();
    let mut reasons = Vec::new();
    for k in &report.kept_vectors {
        if !reasons.contains(&k.reason) {
            reasons.push(k.reason);
        }
    }
    for reason in reasons {
        let kept: Vec<_> = report.kept_vectors.iter().filter(|k| k.reason == reason).collect();
        let why = match reason {
            Unflattened::Budget => tl!("The job's flattened pictures reached their memory limit; print fewer pages at a time."),
            Unflattened::NotDrawn => tl!("They could not be drawn as pictures."),
            Unflattened::CopyFailed => tl!("The print copy could not be read or written."),
            _ => tl!("They could not be flattened."),
        };
        let counted = if kept.iter().any(|k| k.sheet.is_none()) {
            tl!("Every sheet kept its transparency.").to_owned()
        } else {
            trn(current(), kept.len() as u64, "{n} sheet kept its transparency.", "{n} sheets kept their transparency.")
        };
        parts.push(format!("{counted} {why}"));
    }
    parts
}

#[cfg(test)]
mod tests {
    use pdfcraft_engine::print::report::{KeptVectors, Picture};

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
                " (2 sheets printed at less than the resolution asked, the lowest at 149.9 dpi. That is the most a sheet this size can be flattened at. 2 sheets kept their transparency. The job's flattened pictures reached their memory limit; print fewer pages at a time.)"
            )
        );
        let failed = PrintReport { kept_vectors: vec![KeptVectors { sheet: None, reason: Unflattened::CopyFailed }], ..PrintReport::default() };
        assert_eq!(report_notice(&failed).as_deref(), Some(" (Every sheet kept its transparency. The print copy could not be read or written.)"));
    }

    #[test]
    fn sheets_kept_for_different_reasons_are_each_counted_under_their_own() {
        let report = PrintReport {
            kept_vectors: vec![
                KeptVectors { sheet: Some(1), reason: Unflattened::NotDrawn },
                KeptVectors { sheet: Some(2), reason: Unflattened::Budget },
                KeptVectors { sheet: Some(3), reason: Unflattened::Budget },
            ],
            ..PrintReport::default()
        };
        assert_eq!(
            report_notice(&report).as_deref(),
            Some(
                " (1 sheet kept its transparency. They could not be drawn as pictures. 2 sheets kept their transparency. The job's flattened pictures reached their memory limit; print fewer pages at a time.)"
            )
        );
    }

    #[test]
    fn pages_printed_as_images_are_counted_as_pages() {
        let page =
            |index, used| Picture { step: Step::AsImage, index, asked: Some(300.0), used, lowered: Some(Lowered::Permission), width: 10, height: 10 };
        let report = PrintReport { pictures: vec![page(0, 150.0)], ..PrintReport::default() };
        assert_eq!(
            report_notice(&report).as_deref(),
            Some(" (1 page printed at less than the resolution asked, the lowest at 150 dpi. The document allows only low-resolution printing.)")
        );
    }
}
