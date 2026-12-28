//! The paper and orientation chosen in the driver's Properties window.
//!
//! Properties opens on the queue's default paper in the queue's default orientation, whatever the
//! dialog holds, so what comes back is only a choice where it differs from that, and turning the
//! sheet is only a choice when the returned sheet turned relative to the opened one.

use super::{Orientation, spool};

/// The sides the opening paper and the returned one may differ by and still be one sheet, in points:
/// the returned size has been through the driver's tenth-of-a-millimetre units and the form name lookup.
const SAME_SHEET: f64 = 2.0;

/// What Properties opened on and what it returned, each `None` when the driver could not say.
pub(super) struct PropertiesPapers {
    pub opened: Option<spool::Paper>,
    pub returned: Option<spool::Paper>,
}

/// What the user changed in Properties.
#[derive(Debug, PartialEq)]
pub(super) enum Chosen {
    /// A different paper, and the orientation it turned to when that differs from the opened
    /// sheet's, so the dialog's orientation follows it.
    Paper(spool::Paper, Option<Orientation>),
    /// Landscape on the paper the window opened on.
    Landscape,
    /// Portrait on the paper the window opened on, which was landscape.
    Portrait,
}

/// The change the user made to the paper in Properties, if the driver let both be read.
pub(super) fn chosen(p: &PropertiesPapers) -> Option<Chosen> {
    let (opened, returned) = (p.opened.as_ref()?, p.returned.as_ref()?);
    let sides = |(w, h): (f64, f64)| (w.min(h), w.max(h));
    let (o, r) = (sides(opened.1), sides(returned.1));
    let wide = |(w, h): (f64, f64)| w > h + SAME_SHEET;
    let (was_wide, is_wide) = (wide(opened.1), wide(returned.1));
    if (o.0 - r.0).abs() > SAME_SHEET || (o.1 - r.1).abs() > SAME_SHEET {
        let turned = (was_wide != is_wide).then_some(if is_wide { Orientation::Landscape } else { Orientation::Portrait });
        return Some(Chosen::Paper(returned.clone(), turned));
    }
    match (was_wide, is_wide) {
        (false, true) => Some(Chosen::Landscape),
        (true, false) => Some(Chosen::Portrait),
        _ => None,
    }
}

impl super::draft::PrintDraft {
    /// Take over what Properties changed. Label stock is the job's own, so a label keeps it.
    /// The orientation only changes when Properties turned the sheet.
    pub(super) fn adopt_properties_paper(&mut self, chosen: Option<Chosen>) {
        if self.handling == super::Handling::Label {
            return;
        }
        match chosen {
            Some(Chosen::Paper((name, size), turned)) => {
                let before = self.orientation;
                if self.apply_driver_paper(name, size) {
                    self.orientation = turned.unwrap_or(before);
                }
            }
            Some(Chosen::Landscape) => self.orientation = Orientation::Landscape,
            Some(Chosen::Portrait) => self.orientation = Orientation::Portrait,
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
        assert_eq!(chosen(&papers(Some(A3), Some(A4))), Some(Chosen::Paper(("P".into(), A4), None)));
        assert_eq!(chosen(&papers(Some(A3), Some((A3.1, A3.0)))), Some(Chosen::Landscape));
        let custom = (300.0, 400.0);
        assert_eq!(chosen(&papers(Some(A3), Some(custom))), Some(Chosen::Paper(("P".into(), custom), None)));
    }

    #[test]
    fn a_landscape_opening_sheet_is_not_a_turn() {
        let wide = (A3.1, A3.0);
        assert_eq!(chosen(&papers(Some(wide), Some(wide))), None);
        assert_eq!(chosen(&papers(Some(wide), Some((A4.1, A4.0)))), Some(Chosen::Paper(("P".into(), (A4.1, A4.0)), None)));
        assert_eq!(chosen(&papers(Some(wide), Some(A3))), Some(Chosen::Portrait));
        assert_eq!(chosen(&papers(Some(wide), Some(A4))), Some(Chosen::Paper(("P".into(), A4), Some(Orientation::Portrait))));
        assert_eq!(chosen(&papers(Some(A3), Some((A4.1, A4.0)))), Some(Chosen::Paper(("P".into(), (A4.1, A4.0)), Some(Orientation::Landscape))));
    }

    #[test]
    fn a_nearly_square_sheet_counts_as_portrait_throughout() {
        let square = (405.0, 404.0);
        let turned = chosen(&papers(Some((420.0, 400.0)), Some(square)));
        assert_eq!(turned, Some(Chosen::Paper(("P".into(), square), Some(Orientation::Portrait))));
        let mut draft = super::super::draft::PrintDraft { orientation: Orientation::Landscape, ..Default::default() };
        draft.adopt_properties_paper(turned);
        assert_eq!(draft.orientation, Orientation::Portrait);
    }

    #[test]
    fn an_unreadable_side_is_no_choice() {
        assert_eq!(chosen(&papers(None, Some(A4))), None);
        assert_eq!(chosen(&papers(Some(A3), None)), None);
        assert_eq!(chosen(&papers(None, None)), None);
    }
}
