//! The Print dialog's Header & Footer section: a line of text at the top and at the bottom of
//! each printed page, drawn on the print copy only (`Session::print_pdf_with`), never on the
//! document. The lines are this print's: they start empty each time the dialog opens.

use craft::print::ui::PrintSection;
use craft_ui::patterns::form_dialogs::{DialogFields, Param, ParamKind};
use pdfcraft_engine::HeaderFooter;

use super::body::{lbl, note, row_label};
use super::draft::{Handling, PrintDraft, Which};

const HEADER: &str = "running_header";
const FOOTER: &str = "running_footer";
const ALIGN: &str = "running_align";
const ALIGNS: [&str; 3] = ["left", "center", "right"];

/// The section, folded while both lines are empty.
pub(super) fn section(d: &PrintDraft) -> PrintSection {
    let align = vec![(ALIGNS[0].to_owned(), lbl(tl!("Left"))), (ALIGNS[1].to_owned(), lbl(tl!("Center"))), (ALIGNS[2].to_owned(), lbl(tl!("Right")))];
    let current = ALIGNS.get(d.running_align).copied().unwrap_or(ALIGNS[1]);
    let mut params = vec![
        Param::new(HEADER, row_label(tl!("Header:")), ParamKind::text(d.running_header.clone())),
        Param::new(FOOTER, row_label(tl!("Footer:")), ParamKind::text(d.running_footer.clone())),
        Param::new(ALIGN, row_label(tl!("Align:")), ParamKind::choice(align, Some(current.to_owned()))),
    ];
    // Short, and next to the lines: the dialog's full reason sits at the foot of its scroll area.
    if let Some((key, _)) = d.running_refused() {
        let short = if key == OFF_PAGE {
            tl!("A line would print above or below a page too short for it. Print other pages, or clear the line.")
        } else {
            tl!("A line is too wide for a page it prints on and would be cut off. Shorten it.")
        };
        params.push(note(key, short));
    }
    params.push(note(
        "note.running",
        tl!(
            "Printed on this copy only; the document is not changed and the preview does not show it. For example, <<1>> prints the page's place among the pages printed, counting from 1, and <<n>> the document's page count."
        ),
    ));
    if let Some(why) = refusal(d) {
        params.push(note("note.running_refused", why));
    }
    let any = !d.running_header.trim().is_empty() || !d.running_footer.trim().is_empty();
    // `folded` takes whether the section is open: open with text, folded while both are empty.
    PrintSection::new(lbl(tl!("Header & Footer")), params).folded(any)
}

/// Why the lines can't print with this draft, when they can't: Print stays off meanwhile.
pub(super) fn refusal(d: &PrintDraft) -> Option<String> {
    let running = running(d)?;
    if let Some(c) = running.first_undrawable() {
        return Some(crate::content_ui::undrawable_message(c).to_string());
    }
    if d.which == Which::Area {
        return Some(tl!("A header or footer can't print with a selected area. Print the whole page, or clear the header and footer.").to_string());
    }
    // Label printing cuts each sheet to the area the page prints in, which can leave out both lines.
    if d.handling == Handling::Label {
        return Some(tl!("A header or footer can't print with Label, which prints only the area of each page that has content. Choose another page handling, or clear the header and footer.").to_string());
    }
    (d.as_image || d.black_only).then(|| {
        tl!("A header or footer can't print with Print as image or Print colours as black. Turn those off, or clear the header and footer.")
            .to_string()
    })
}

/// Why the lines can't print on `doc`: a document that allows only low-resolution printing
/// always prints as pictures, which the engine refuses a header or footer with.
pub(super) fn document_refusal(d: &PrintDraft, doc: &pdfcraft_engine::Document) -> Option<String> {
    let low_res_only = doc.allows_printing() && doc.permissions().is_some_and(|p| !p.print_high_quality());
    (low_res_only && running(d).is_some()).then(|| {
        tl!("This document allows only low-resolution printing, which prints the pages as pictures, so a header or footer can't print with it. Clear the header and footer.")
            .to_string()
    })
}

/// Why the engine would refuse the lines on the pages `d` prints, such as a line wider than its
/// page: the preview doesn't show the lines, so a clipped one would be found only on paper.
/// Checked before Will Print, so a refused print runs no document script.
pub(super) fn page_refusal(
    d: &PrintDraft,
    session: &pdfcraft_engine::Session,
    id: pdfcraft_engine::DocId,
) -> Result<(), pdfcraft_engine::RunningRefusal> {
    let (Some(running), Some(doc)) = (running(d), session.get(id).filter(|doc| doc.allows_printing())) else { return Ok(()) };
    let labels: Vec<String> = doc.info.pages.iter().map(|p| p.label.clone()).collect();
    // A draft that names no job is refused by Print itself, not as a header or footer refusal.
    let Ok(settings) = d.settings(doc.info.pages.len(), &labels) else { return Ok(()) };
    session.check_header_footer(id, &settings.pages, &running, settings.content)
}

/// The note key for a line too wide for its page.
pub(super) const TOO_WIDE: &str = "note.running_too_wide";
/// The note key for a line that would print above or below its page.
pub(super) const OFF_PAGE: &str = "note.running_off_page";

/// The engine's reason for a refused line in the dialog's words: the engine offers the margins and
/// the font size, which the dialog has no controls for, so only what the dialog can change is left.
pub(super) fn dialog_wording(why: &str) -> String {
    const TOO_WIDE_FIX: &str = ": shorten it, or choose a smaller font size or margins";
    const OFF_PAGE_FIX: &str = ": choose smaller top and bottom margins or a smaller font size";
    if let Some(head) = why.strip_suffix(TOO_WIDE_FIX) {
        format!("{head}: shorten it")
    } else if let Some(head) = why.strip_suffix(OFF_PAGE_FIX) {
        format!("{head}: print other pages, or clear the line")
    } else {
        why.to_owned()
    }
}

/// The header and footer to print, `None` while both lines are empty.
pub(super) fn running(d: &PrintDraft) -> Option<HeaderFooter> {
    if d.running_header.trim().is_empty() && d.running_footer.trim().is_empty() {
        return None;
    }
    let slot = d.running_align.min(2);
    let mut hf = HeaderFooter::default();
    if let Some(t) = hf.text.get_mut(slot) {
        t.clone_from(&d.running_header);
    }
    if let Some(t) = hf.text.get_mut(3 + slot) {
        t.clone_from(&d.running_footer);
    }
    Some(hf)
}

/// The draft's lines, for `fields_from_draft`.
pub(super) fn fields(d: &PrintDraft, f: &mut DialogFields) {
    f.set(HEADER, d.running_header.clone());
    f.set(FOOTER, d.running_footer.clone());
    f.set(ALIGN, ALIGNS.get(d.running_align).copied().unwrap_or(ALIGNS[1]));
}

/// The edited lines onto the draft.
pub(super) fn apply(d: &mut PrintDraft, f: &DialogFields, edited: &[String]) {
    let on = |key: &str| edited.iter().any(|e| e == key);
    if on(HEADER)
        && let Some(t) = f.text(HEADER)
    {
        d.running_header = t.to_owned();
    }
    if on(FOOTER)
        && let Some(t) = f.text(FOOTER)
    {
        d.running_footer = t.to_owned();
    }
    if on(ALIGN)
        && let Some(i) = f.text(ALIGN).and_then(|t| ALIGNS.iter().position(|a| *a == t))
    {
        d.running_align = i;
    }
}
