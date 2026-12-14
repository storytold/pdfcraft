//! The Print dialog's paper list (print.page-setup): the standard sizes, then paper sizes of a
//! person's own, added with Custom… beside Paper and kept with the settings. Which paper each
//! printer prints on is remembered with the rest of its setup (`print_ui::setups`, #2001), by name,
//! so a custom paper is found again however the list changes.

use pdfcraft_engine::print::PAPERS;
use serde::{Deserialize, Serialize};

use crate::print_ui::PrintDraft;
use crate::units::Unit;

/// The largest side a custom paper can have, in points: PDF's own page limit (200 inches).
pub const MAX_SIDE: f64 = 14_400.0;
/// The smallest side, in points (one inch).
pub const MIN_SIDE: f64 = 72.0;
/// How many custom papers the settings keep.
pub const MAX_CUSTOM: usize = 100;
/// The longest name a custom paper keeps, in characters.
const MAX_NAME: usize = 64;

/// A paper size added in the Print dialog (points, portrait).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomPaper {
    pub name: String,
    pub width: f64,
    pub height: f64,
}

impl CustomPaper {
    /// A custom paper from a name and two sides in points, portrait; None when the name is empty
    /// or a side is outside [`MIN_SIDE`]..=[`MAX_SIDE`], or a standard paper already has the name
    /// (any case), which would otherwise be found first when the paper is looked up by name.
    pub fn new(name: &str, a: f64, b: f64) -> Option<Self> {
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
        let fits = |v: f64| v.is_finite() && (MIN_SIDE..=MAX_SIDE).contains(&v);
        let standard = PAPERS.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name));
        (!name.is_empty() && !standard && fits(a) && fits(b)).then(|| Self { name, width: a.min(b), height: a.max(b) })
    }
}

/// Custom papers read back from the settings, which are untrusted: each one is checked as if it
/// were typed, a name already taken keeps its first size, and at most [`MAX_CUSTOM`] are kept.
pub fn read_custom(value: &serde_json::Value) -> Vec<CustomPaper> {
    let Some(list) = value.as_array() else { return Vec::new() };
    let mut out: Vec<CustomPaper> = Vec::new();
    for item in list {
        let (Some(name), Some(w), Some(h)) = (item["name"].as_str(), item["width"].as_f64(), item["height"].as_f64()) else { continue };
        if let Some(paper) = CustomPaper::new(name, w, h)
            && !out.iter().any(|p| p.name == paper.name)
            && out.len() < MAX_CUSTOM
        {
            out.push(paper);
        }
    }
    out
}

/// True when `name` can name a paper: a standard size's own name, or one a custom paper could
/// have been given ([`CustomPaper::new`] keeps it as it is).
pub fn is_paper_name(name: &str) -> bool {
    PAPERS.iter().any(|(n, _)| *n == name) || CustomPaper::new(name, MIN_SIDE, MIN_SIDE).is_some_and(|p| p.name == name)
}

impl PrintDraft {
    /// The paper list: the standard sizes, then the custom ones.
    pub fn paper_count(&self) -> usize {
        self.papers.len() + self.custom_papers.len()
    }

    /// The chosen paper's size (points, portrait).
    pub fn paper_size(&self) -> (f64, f64) {
        match self.paper.checked_sub(self.papers.len()) {
            None => self.papers.get(self.paper).map_or(PAPERS[0].1, |p| p.1),
            Some(c) => self.custom_papers.get(c).map_or(PAPERS[0].1, |p| (p.width, p.height)),
        }
    }

    /// The chosen paper's name (a standard name, or the custom paper's).
    pub fn paper_name(&self) -> String {
        self.paper_name_at(self.paper)
    }

    /// The name of the paper at `index` in the list; the first size's for a stale index.
    pub fn paper_name_at(&self, index: usize) -> String {
        match index.checked_sub(self.papers.len()) {
            None => self.papers.get(index).map_or_else(|| PAPERS[0].0.to_string(), |p| p.0.clone()),
            Some(c) => self.custom_papers.get(c).map_or_else(|| PAPERS[0].0.to_string(), |p| p.name.clone()),
        }
    }

    /// The index of the paper called `name`, standard or custom.
    pub fn paper_index(&self, name: &str) -> Option<usize> {
        self.papers
            .iter()
            .position(|(n, _)| *n == name)
            .or_else(|| self.custom_papers.iter().position(|p| p.name == name).map(|i| self.papers.len() + i))
    }

    /// True when the chosen paper is a custom one (which can be removed).
    pub fn paper_is_custom(&self) -> bool {
        self.paper >= self.papers.len()
    }

    /// Add (or replace, by name) a custom paper and choose it.
    pub fn add_custom_paper(&mut self, paper: CustomPaper) {
        self.custom_papers.retain(|p| p.name != paper.name);
        if self.custom_papers.len() >= MAX_CUSTOM {
            self.custom_papers.remove(0);
        }
        self.custom_papers.push(paper);
        // Add is an explicit choice too: an outstanding driver read must not replace it.
        self.paper_overridden = true;
        self.paper = self.papers.len() + self.custom_papers.len() - 1;
    }

    /// The custom paper on the list of `size` points (either way round), to half a point.
    fn custom_paper_of_size(&self, size: (f64, f64)) -> Option<usize> {
        // `f64::min` drops a NaN side, so a page of no real size could match a square paper.
        if !(size.0.is_finite() && size.1.is_finite()) {
            return None;
        }
        let (short, long) = (size.0.min(size.1), size.0.max(size.1));
        let pos = self.custom_papers.iter().position(|p| (p.width - short).abs() <= 0.5 && (p.height - long).abs() <= 0.5)?;
        Some(self.papers.len() + pos)
    }

    /// Whether Match page at 100% can give a PDF page of `size` points a paper: one on the list
    /// of that size, or a custom one ([`MIN_SIDE`]..=[`MAX_SIDE`]).
    pub fn can_match_page(&self, size: (f64, f64)) -> bool {
        self.matching_paper(size).or_else(|| self.custom_paper_of_size(size)).is_some() || CustomPaper::new("page", size.0, size.1).is_some()
    }

    /// Match page at 100%: choose the paper of a PDF page's `size` (points), standard, the
    /// printer's or custom; a page of no listed size gets a custom paper of its own, named by its
    /// size in `units`. False, and nothing chosen, for a page outside the custom paper limits.
    pub fn match_page(&mut self, size: (f64, f64), units: Unit) -> bool {
        if let Some(paper) = self.matching_paper(size).or_else(|| self.custom_paper_of_size(size)) {
            self.paper = paper;
            return true;
        }
        // Checked on the page's own sides first: `f64::min` would drop a NaN side.
        let Some(page) = CustomPaper::new("page", size.0, size.1) else { return false };
        match CustomPaper::new(&units.size(page.width, page.height), page.width, page.height) {
            Some(paper) => {
                self.add_custom_paper(paper);
                true
            }
            None => false,
        }
    }

    /// Take the chosen custom paper off the list; the dialog goes back to the first size.
    pub fn remove_custom_paper(&mut self) {
        if let Some(i) = self.paper.checked_sub(self.papers.len())
            && i < self.custom_papers.len()
        {
            self.custom_papers.remove(i);
            self.paper = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_custom_paper_is_portrait_named_and_within_pdfs_limits() {
        let p = CustomPaper::new("  Legal, tray 2 ", 1008.0, 612.0).unwrap();
        assert_eq!((p.name.as_str(), p.width, p.height), ("Legal, tray 2", 612.0, 1008.0));
        assert!(CustomPaper::new("", 612.0, 792.0).is_none());
        assert!(CustomPaper::new("\u{1}", 612.0, 792.0).is_none());
        assert!(CustomPaper::new("Tiny", 10.0, 792.0).is_none());
        assert!(CustomPaper::new("Huge", 612.0, 20_000.0).is_none());
        assert!(CustomPaper::new("NaN", f64::NAN, 792.0).is_none());
        assert_eq!(CustomPaper::new(&"x".repeat(500), 612.0, 792.0).unwrap().name.chars().count(), MAX_NAME);
    }

    #[test]
    fn settings_are_read_as_untrusted() {
        let v = serde_json::json!([
            { "name": "Label", "width": 288.0, "height": 432.0 },
            { "name": "Label", "width": 300.0, "height": 400.0 },
            { "name": "Bad", "width": -1.0, "height": 432.0 },
            { "name": 5, "width": 288.0, "height": 432.0 },
            "nonsense",
        ]);
        assert_eq!(read_custom(&v), vec![CustomPaper { name: "Label".into(), width: 288.0, height: 432.0 }]);
        assert!(read_custom(&serde_json::json!(5)).is_empty());
        let many: Vec<_> = (0..300).map(|i| serde_json::json!({ "name": format!("P{i}"), "width": 300.0, "height": 400.0 })).collect();
        assert_eq!(read_custom(&serde_json::Value::Array(many)).len(), MAX_CUSTOM);
        // A paper name read back is a standard name, or one a custom paper could have.
        assert!(is_paper_name("A4") && is_paper_name("Label 4×6"));
        assert!(!is_paper_name("a4") && !is_paper_name("") && !is_paper_name(" Label") && !is_paper_name(&"x".repeat(MAX_NAME + 1)));
    }

    #[test]
    fn the_paper_list_is_the_standard_sizes_then_the_custom_ones() {
        let mut d = PrintDraft::default();
        assert_eq!(d.paper_count(), PAPERS.len());
        d.add_custom_paper(CustomPaper::new("Label", 288.0, 432.0).unwrap());
        assert_eq!((d.paper, d.paper_name().as_str(), d.paper_size()), (PAPERS.len(), "Label", (288.0, 432.0)));
        assert_eq!(d.paper_index("A4"), PAPERS.iter().position(|(n, _)| *n == "A4"));
        assert_eq!(d.paper_index("Label"), Some(PAPERS.len()));
        // The same name replaces the size; removing goes back to the first standard size.
        d.add_custom_paper(CustomPaper::new("Label", 300.0, 400.0).unwrap());
        assert_eq!((d.paper_count(), d.paper_size()), (PAPERS.len() + 1, (300.0, 400.0)));
        d.remove_custom_paper();
        assert_eq!((d.paper_count(), d.paper), (PAPERS.len(), 0));
        // A stale index reads as the first size, never out of bounds.
        d.paper = PAPERS.len() + 7;
        assert_eq!(d.paper_size(), PAPERS[0].1);
    }

    #[test]
    fn a_page_of_no_listed_size_is_matched_with_a_custom_paper_of_its_size() {
        let mut d = PrintDraft::default();
        // A standard size is chosen as it is, whichever way round.
        assert!(d.match_page((841.89, 595.28), Unit::Millimetres));
        assert_eq!((d.paper_name().as_str(), d.custom_papers.len()), ("A4", 0));
        // Any other size gets a custom paper, portrait, named by its size; matched again, the same one.
        assert!(d.match_page((400.0, 300.0), Unit::Points));
        assert_eq!((d.paper_name().as_str(), d.paper_size()), ("300.0 × 400.0 pt", (300.0, 400.0)));
        d.paper = 0;
        assert!(d.match_page((300.2, 400.0), Unit::Millimetres));
        assert_eq!((d.paper_size(), d.custom_papers.len()), ((300.0, 400.0), 1));
        // Outside what a custom paper takes: no button to press, and nothing changes.
        for size in [(10.0, 400.0), (612.0, MAX_SIDE + 1.0), (f64::NAN, 400.0)] {
            assert!(!d.can_match_page(size), "{size:?}");
            assert!(!d.match_page(size, Unit::Points));
        }
        assert_eq!((d.paper_size(), d.custom_papers.len()), ((300.0, 400.0), 1));
    }
}
