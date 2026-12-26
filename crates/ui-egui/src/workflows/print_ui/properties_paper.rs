//! The paper and orientation chosen in the driver's Properties window.
//!
//! Properties always opens on the queue's default paper in portrait, whatever the dialog holds,
//! so what comes back is only a choice where it differs from that.

use super::{Orientation, spool};

/// The sides the opening paper and the returned one may differ by and still be one sheet, in points.
const SAME_SHEET: f64 = 2.0;

/// What Properties opened on and what it returned, each `None` when the driver could not say.
pub(super) struct PropertiesPapers {
    pub opened: Option<spool::Paper>,
    pub returned: Option<spool::Paper>,
}

/// What the user changed in Properties.
#[derive(Debug, PartialEq)]
pub(super) enum Chosen {
    /// A different paper (and, if it is wider than tall, landscape).
    Paper(spool::Paper),
    /// Landscape on the paper the window opened on.
    Landscape,
}

/// The change the user made to the paper in Properties, if the driver let both be read.
pub(super) fn chosen(p: &PropertiesPapers) -> Option<Chosen> {
    let (opened, returned) = (p.opened.as_ref()?, p.returned.as_ref()?);
    let sides = |(w, h): (f64, f64)| (w.min(h), w.max(h));
    let (o, r) = (sides(opened.1), sides(returned.1));
    if (o.0 - r.0).abs() > SAME_SHEET || (o.1 - r.1).abs() > SAME_SHEET {
        return Some(Chosen::Paper(returned.clone()));
    }
    (returned.1.0 > returned.1.1 + SAME_SHEET).then_some(Chosen::Landscape)
}

/// The paper Properties opens on for `printer`: the queue's configured default.
pub(super) fn opening_paper(printer: &str, source: Option<&super::DefaultPaperSource>) -> Option<spool::Paper> {
    match source {
        Some(source) => source(printer),
        None => spool::printer_default_paper(printer),
    }
}

impl super::draft::PrintDraft {
    /// Take over what Properties changed. Label stock is the job's own, so a label keeps it.
    /// The orientation only changes when Properties turned the sheet to landscape.
    pub(super) fn adopt_properties_paper(&mut self, chosen: Option<Chosen>) {
        if self.handling == super::Handling::Label {
            return;
        }
        match chosen {
            Some(Chosen::Paper((name, size))) => {
                let before = self.orientation;
                self.apply_driver_paper(name, size);
                if size.0 <= size.1 {
                    self.orientation = before;
                }
            }
            Some(Chosen::Landscape) => self.orientation = Orientation::Landscape,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn papers(opened: Option<(f64, f64)>, returned: Option<(f64, f64)>) -> PropertiesPapers {
        let paper = |s| ("P".to_string(), s);
        PropertiesPapers { opened: opened.map(paper), returned: returned.map(paper) }
    }

    const A3: (f64, f64) = (841.89, 1190.55);
    const A4: (f64, f64) = (595.28, 841.89);

    #[test]
    fn only_a_difference_from_the_opening_paper_is_a_choice() {
        assert_eq!(chosen(&papers(Some(A3), Some(A3))), None);
        assert_eq!(chosen(&papers(Some(A3), Some((A3.0 + 1.0, A3.1 - 1.0)))), None);
        assert_eq!(chosen(&papers(Some(A3), Some(A4))), Some(Chosen::Paper(("P".into(), A4))));
        assert_eq!(chosen(&papers(Some(A3), Some((A3.1, A3.0)))), Some(Chosen::Landscape));
        let custom = (300.0, 400.0);
        assert_eq!(chosen(&papers(Some(A3), Some(custom))), Some(Chosen::Paper(("P".into(), custom))));
    }

    #[test]
    fn an_unreadable_side_is_no_choice() {
        assert_eq!(chosen(&papers(None, Some(A4))), None);
        assert_eq!(chosen(&papers(Some(A3), None)), None);
        assert_eq!(chosen(&papers(None, None)), None);
    }
}
