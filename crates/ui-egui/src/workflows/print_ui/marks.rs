//! The Print dialog's Printer's marks section: the window over `doc_print`'s `marks` and
//! `marks_weight`. The marks are drawn on the print copy only; the page grows if it has
//! no room for them, so with Fit or Shrink it can print smaller, and at Actual size or a custom
//! scale the paper needs room for the page and its marks.
//!
//! The section is off, and folded, until asked for. It says why it cannot be used (a layout that
//! prints more than one page a sheet, a printed area, pages printed as pictures) instead of
//! letting the print fail.

use craft::print::ui::PrintSection;
use craft_ui::patterns::form_dialogs::{DialogFields, Param};
use pdfcraft_engine::{DocId, MarkedPage, PrinterMarks};

use super::PdfCraftApp;
use super::body::{check, choice, lbl, note, row_label};
use super::draft::{Handling, PrintDraft, Which};

/// The kinds of mark: the row key, its caption and how the choices name it in the settings file.
const KINDS: [(&str, &str); 5] = [
    ("mark_trim", "trim"),
    ("mark_bleed", "bleed"),
    ("mark_registration", "registration"),
    ("mark_color_bars", "color_bars"),
    ("mark_page_info", "page_info"),
];
/// The line weights offered, in points.
const WEIGHTS: [f64; 3] = [0.25, 0.5, 1.0];

/// What the section holds: the marks asked for, and what the preview keeps between passes.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkChoices {
    /// Print printer's marks.
    pub on: bool,
    /// Trim, bleed, registration, colour bars and page information, in that order.
    pub kinds: [bool; 5],
    /// Line weight, points.
    pub weight: f64,
    /// The document allows only low-resolution printing, so it always prints as pictures; set each
    /// pass from the document.
    pub document_low_res: bool,
    /// The pages the marks make, kept for the key they were made for.
    pages: Option<(PagesKey, MarkedPages)>,
}

/// The marked pages, or why the marks do not fit.
type MarkedPages = Result<Vec<MarkedPage>, String>;
type PagesKey = (DocId, u64, Vec<usize>, [bool; 5], u64);

impl Default for MarkChoices {
    fn default() -> Self {
        MarkChoices { on: false, kinds: [true; 5], weight: WEIGHTS[0], document_low_res: false, pages: None }
    }
}

impl MarkChoices {
    /// The choices for the settings file.
    pub fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({ "on": self.on, "weight": self.weight });
        for ((_, name), on) in KINDS.iter().zip(self.kinds) {
            v[*name] = on.into();
        }
        v
    }

    /// The choices read back; `None` for anything that is not a complete, valid record, so the
    /// defaults stay.
    pub fn from_json(v: &serde_json::Value) -> Option<MarkChoices> {
        let flag = |name: &str| v.get(name)?.as_bool();
        let mut kinds = [false; 5];
        for (slot, (_, name)) in kinds.iter_mut().zip(KINDS) {
            *slot = flag(name)?;
        }
        let weight = v.get("weight")?.as_f64().filter(|w| WEIGHTS.contains(w))?;
        Some(MarkChoices { on: flag("on")?, kinds, weight, ..MarkChoices::default() })
    }
}

impl PrintDraft {
    /// Why printer's marks cannot print with these choices, in the person's words; `None` when
    /// they can. The engine itself refuses only pages printed as pictures (Print as image, black
    /// only, low resolution); an area and the other layouts are kept from having marks here.
    pub(super) fn marks_unavailable(&self) -> Option<&'static str> {
        if self.which == Which::Area {
            Some(tl!("A printed area prints without printer's marks."))
        } else if self.handling != Handling::Size {
            Some(tl!("Printer's marks print one page a sheet. Choose Size under Page Sizing & Handling."))
        } else if self.raster().is_some() {
            Some(tl!("Printer's marks print the pages as they are, not as pictures. Turn off Print as image and Print colours as black."))
        } else if self.marks.document_low_res {
            Some(tl!("This document allows only low-resolution printing, which always prints as pictures, so it can't take printer's marks."))
        } else {
            None
        }
    }

    /// The marks the job prints: what is asked for when it can print, with the information line
    /// naming `label` and dated `(year, month, day)`. `None` when none are asked for or none can print.
    pub(super) fn printer_marks(&self, label: &str, (y, m, d): (i64, u32, u32)) -> Option<PrinterMarks> {
        let c = &self.marks;
        if !c.on || !c.kinds.contains(&true) || self.marks_unavailable().is_some() {
            return None;
        }
        let [trim, bleed, registration, color_bars, page_info] = c.kinds;
        Some(PrinterMarks {
            trim,
            bleed,
            registration,
            color_bars,
            page_info,
            line_weight: c.weight,
            label: label.to_owned(),
            date: format!("{y:04}-{m:02}-{d:02}"),
            ..PrinterMarks::default()
        })
    }
}

/// The section: folded until marks are on, its rows off with the reason when they cannot print.
pub(super) fn section(d: &PrintDraft) -> PrintSection {
    let c = &d.marks;
    let why = d.marks_unavailable();
    let live = |row: Param| if why.is_some() { row.disabled() } else { row.enabled_when("marks", true) };
    let mut rows = vec![if why.is_some() {
        check("marks", lbl(tl!("Print printer's marks")), c.on).disabled()
    } else {
        check("marks", lbl(tl!("Print printer's marks")), c.on)
    }];
    if let Some(reason) = why {
        rows.push(note("note.marks_off", reason));
    }
    let captions = [tl!("Trim marks"), tl!("Bleed marks"), tl!("Registration marks"), tl!("Colour bars"), tl!("Page information")];
    for (((key, _), caption), on) in KINDS.iter().zip(captions).zip(c.kinds) {
        rows.push(live(check(key, lbl(caption), on)));
    }
    let weights = WEIGHTS.iter().map(|w| (weight_id(*w), lbl(format!("{w} pt")))).collect();
    rows.push(live(choice("mark_weight", row_label(tl!("Line weight:")), weights, &weight_id(c.weight))));
    if c.on && why.is_none() && !c.kinds.contains(&true) {
        rows.push(note("note.marks_none", tl!("No kind of mark is ticked, so none print.")));
    }
    // The answer kept is for the kinds last asked about, so it says nothing once none is ticked.
    if c.on
        && why.is_none()
        && c.kinds.contains(&true)
        && let Some((_, Err(reason))) = &c.pages
    {
        rows.push(note("note.marks_fail", reason.clone()));
    }
    rows.push(note(
        "note.marks",
        tl!("The marks print around each page and the document is not changed. The page grows if it has no room for them, so with Fit or Shrink it can print smaller; at Actual size or a custom scale the paper needs room for the page and its marks. The preview shows that room, not the marks themselves."),
    ));
    PrintSection::new(lbl(tl!("Printer's marks")), rows).folded(c.on)
}

fn weight_id(w: f64) -> String {
    w.to_string()
}

/// The rows' values for the draft's choices.
pub(super) fn set_fields(c: &MarkChoices, f: &mut DialogFields) {
    f.set("marks", c.on);
    for ((key, _), on) in KINDS.iter().zip(c.kinds) {
        f.set(*key, on);
    }
    f.set("mark_weight", weight_id(c.weight));
}

/// Applies the rows edited since the last pass.
pub(super) fn read_fields(c: &mut MarkChoices, f: &DialogFields, edited: &[String]) {
    let on = |key: &str| edited.iter().any(|e| e == key);
    if on("marks")
        && let Some(v) = f.bool("marks")
    {
        c.on = v;
    }
    for ((key, _), slot) in KINDS.iter().zip(c.kinds.iter_mut()) {
        if on(key)
            && let Some(v) = f.bool(key)
        {
            *slot = v;
        }
    }
    if on("mark_weight")
        && let Some(w) = f.text("mark_weight").and_then(|t| t.parse::<f64>().ok()).filter(|w| WEIGHTS.contains(w))
    {
        c.weight = w;
    }
}

impl PdfCraftApp {
    /// The marks the dialog's job prints for document `id`, `None` when it prints none.
    pub(super) fn dialog_marks(&mut self, id: DocId) -> Option<PrinterMarks> {
        let doc = self.session.get(id)?;
        let low_res = doc.allows_printing() && doc.permissions().is_some_and(|p| !p.print_high_quality());
        let name = doc.name.clone();
        self.print_draft.marks.document_low_res = low_res;
        self.print_draft.printer_marks(&name, self.session.today())
    }

    /// Every page with the room the marks need on `pages`: what the print copy lays out. `None`
    /// when no marks print, or when they can't (a page too wide for a PDF), when the preview lays
    /// out the pages as they are. Kept until the document, the pages or the marks change.
    pub(super) fn marked_pages(&mut self, id: DocId, pages: &[usize]) -> Option<Vec<MarkedPage>> {
        let marks = self.dialog_marks(id)?;
        let generation = self.session.get(id)?.edit_generation();
        let key: PagesKey = (id, generation, pages.to_vec(), self.print_draft.marks.kinds, marks.line_weight.to_bits());
        if let Some((held, marked)) = &self.print_draft.marks.pages
            && *held == key
        {
            return marked.clone().ok();
        }
        let marked = self.session.check_printer_marks(id, pages, &marks).map_err(|e| e.to_string());
        self.print_draft.marks.pages = Some((key, marked.clone()));
        marked.ok()
    }

    /// For a pass whose settings name no job: the document's limits are read again and the answer
    /// kept for the pages asked for before is dropped, so the section gives no reason that is out of date.
    pub(super) fn forget_marked_pages(&mut self, id: DocId) {
        let _ = self.dialog_marks(id);
        self.print_draft.marks.pages = None;
    }

    /// Refuse a print whose marks can't fit the pages as they are now, from the answer the preview
    /// keeps. Settings that name no job are left to the print itself to say. Run before the Will
    /// Print action, so an obvious misfit changes nothing; a page the action would have removed is
    /// refused too, as what the action does can't be known before it runs and can't be undone.
    pub(super) fn check_marks_before_print(&mut self, id: DocId) -> Result<(), String> {
        let Some(doc) = self.session.get(id) else { return Ok(()) };
        let labels: Vec<String> = doc.info.pages.iter().map(|p| p.label.clone()).collect();
        let Ok(settings) = self.print_draft.settings(doc.info.pages.len(), &labels) else { return Ok(()) };
        if self.dialog_marks(id).is_none() || self.marked_pages(id, &settings.pages).is_some() {
            return Ok(());
        }
        match &self.print_draft.marks.pages {
            Some((_, Err(reason))) => Err(reason.clone()),
            _ => Ok(()),
        }
    }
}

/// `reason` a print was refused, with a word that the document's own print action has already run
/// (and what it changed stays) when `action_ran`: the refusal came after it, on the pages it left.
pub(super) fn refused_after_action(reason: String, action_ran: bool) -> String {
    if action_ran { format!("{reason} {}", tl!("The document's own print action has already run, and what it changed stays.")) } else { reason }
}

#[cfg(test)]
mod policy_tests;
