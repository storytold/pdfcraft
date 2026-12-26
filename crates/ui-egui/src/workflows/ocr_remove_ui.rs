//! Scan & OCR ▸ Remove recognized text…: take the invisible text an earlier recognition added off
//! the chosen pages. The dialog counts what can and cannot go before anything is done, and the
//! result names every page that was left alone, with the reason.

use craft::pages::PageRange;
use craft::pages::ui::{PageRangeChoices, PageRangeOptions};
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::{DocId, EditError};
use pdfcraft_engine::ocr::remove::{PageOutcome, REFUSED_WHY};

use crate::PdfCraftApp;
use crate::i18n;

const KEY: &str = "ocr.remove_text";

/// What a chosen set of pages holds, for the dialog's summary and the result notice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Tally {
    removable: usize,
    /// 1-based pages that have invisible text that cannot all come off.
    refused: Vec<usize>,
}

impl Tally {
    /// Counts `pages` (0-based) against what each page of the document holds.
    fn of(outcomes: &[PageOutcome], pages: &[usize]) -> Self {
        let mut t = Self::default();
        for outcome in pages.iter().filter_map(|&p| outcomes.get(p).map(|o| (p, o))) {
            match outcome {
                (_, PageOutcome::Removed { .. }) => t.removable += 1,
                (p, PageOutcome::Refused) => t.refused.push(p + 1),
                (_, PageOutcome::NoRecognizedText) => {}
            }
        }
        t
    }
}

/// 1-based pages as a person writes them: "2", "2, 4", "2–5, 9".
fn page_list(pages: &[usize]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < pages.len() {
        let mut j = i;
        while j + 1 < pages.len() && pages[j].checked_add(1) == Some(pages[j + 1]) {
            j += 1;
        }
        parts.push(if j > i { format!("{}\u{2013}{}", pages[i], pages[j]) } else { pages[i].to_string() });
        i = j + 1;
    }
    parts.join(", ")
}

/// "Page 4 cannot be cleared: <why>" in the number the pages call for; `None` when none were refused.
fn refused_sentence(refused: &[usize], one: &str, other: &str) -> Option<String> {
    if refused.is_empty() {
        return None;
    }
    let template = i18n::trn(i18n::current(), refused.len() as u64, one, other);
    Some(i18n::fmt(&template, &[("pages", &page_list(refused)), ("why", REFUSED_WHY)]))
}

/// The dialog's summary of `tally`: what will go and what cannot.
fn summary(tally: &Tally) -> String {
    let mut lines = vec![if tally.removable == 0 {
        tl!("None of these pages has recognized text that can be removed.").to_string()
    } else {
        i18n::trn(
            i18n::current(),
            tally.removable as u64,
            "{n} page has recognized text you can remove.",
            "{n} pages have recognized text you can remove.",
        )
    }];
    lines.extend(refused_sentence(&tally.refused, "Page {pages} cannot be cleared: {why}.", "Pages {pages} cannot be cleared: {why}."));
    lines.join("\n")
}

/// The dialog over `fields`: the pages, a note on what removing does, and the live summary for the
/// pages chosen. Remove is off while nothing on them can be removed.
fn remove_dialog<'a>(fields: &'a mut DialogFields, outcomes: &[PageOutcome], current: usize) -> ParamDialog<'a> {
    let count = outcomes.len();
    let pages = PageRangeOptions::value(fields, "range").unwrap_or_default().pages(count, current, &[]);
    let tally = Tally::of(outcomes, &pages);
    let rows = vec![
        Param::read_only_text(
            "note",
            "",
            tl!("Removes the text an earlier recognition added. The pages look the same; Find and copy no longer see that text. Undo (Ctrl+Z) puts it back."),
        )
        .full_width(),
        PageRangeOptions::param("range", tl!("Pages"), count, current, PageRangeChoices::CurrentFromTo),
        Param::read_only_text("summary", "", Label::from(summary(&tally))).full_width(),
    ];
    let mut d = ParamDialog::new(KEY, tl!("Remove recognized text"), rows)
        .shaped(|dialog| dialog.roomy(true))
        .values(Bind::bound(fields))
        .ok_label(Label::from(tl!("Remove")))
        .ok_enabled(tally.removable > 0);
    if tally.removable == 0 {
        d = d.ok_reason(Label::from(tl!("There is no recognized text to remove on these pages")));
    }
    d
}

/// The document and page a Remove recognized text dialog was opened on, and the state of that
/// document when it was counted. Confirming acts on this document, whichever tab is active by then.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RemoveTarget {
    doc: DocId,
    current: usize,
    generation: u64,
}

impl PdfCraftApp {
    /// Opens the dialog on the active document, or says why it cannot be used on it.
    pub(crate) fn open_remove_recognized_text(&mut self, ctx: &egui::Context) {
        let Some((vi, doc)) = self.active_ids() else { return };
        let current = self.views[vi].current();
        let mut fields = DialogFields::new();
        fields.set("range", PageRangeOptions::field_value(&PageRange::default()));
        self.open_remove_dialog(ctx, doc, current, fields);
    }

    /// Counts `doc` and opens the dialog over it with `fields`, remembering what it was opened on.
    fn open_remove_dialog(&mut self, ctx: &egui::Context, doc: DocId, current: usize, fields: DialogFields) {
        let outcomes = match self.session.plan_remove_recognized_text(doc, &[]) {
            Ok((report, _)) => report.pages.iter().map(|p| p.outcome).collect::<Vec<_>>(),
            Err(e) => return self.notify(refusal_text(&e)),
        };
        let Some(generation) = self.session.get(doc).map(|d| d.content_generation()) else { return };
        let dialog = HostedParamDialog::new(ctx, KEY, fields, move |f| remove_dialog(f, &outcomes, current));
        crate::dialogs::host::open(self, dialog);
        self.remove_text_target = Some(RemoveTarget { doc, current, generation });
    }

    /// While the dialog is open, keeps its count true to the document it was opened on: changed
    /// meanwhile (a recognition landing, an undo), it is counted again with the same choices; closed,
    /// it is closed too.
    fn refresh_remove_dialog(&mut self, ctx: &egui::Context) {
        let Some(target) = self.remove_text_target else { return };
        let id = dialog_id(KEY);
        let Some(fields) = self.dialogs.get_by_id::<HostedParamDialog>(id).map(|d| d.fields().clone()) else {
            self.remove_text_target = None;
            return;
        };
        let now = self.session.get(target.doc).map(|d| d.content_generation());
        if now == Some(target.generation) {
            return;
        }
        // Cancelled now (its answer discarded), so the id is free for the dialog that replaces it.
        self.dialogs.cancel_by_id(ctx, id);
        let _ = self.dialogs.take_by_id::<HostedParamDialog>(id);
        self.remove_text_target = None;
        if now.is_some() {
            self.open_remove_dialog(ctx, target.doc, target.current, fields);
        }
    }

    /// Removes the text when the dialog was answered with Remove, from the document it was opened on.
    pub(crate) fn remove_recognized_text_pass(&mut self, ctx: &egui::Context) {
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else {
            return self.refresh_remove_dialog(ctx);
        };
        let target = self.remove_text_target.take();
        let Some(result) = answer.ok() else { return };
        let Some(RemoveTarget { doc: id, current, .. }) = target else { return };
        let Some(count) = self.session.get(id).map(|d| d.info.pages.len()) else {
            return self.notify_tr("The document was closed, so nothing was removed");
        };
        let pages = PageRangeOptions::value(&result.fields, "range").unwrap_or_default().pages(count, current, &[]);
        if pages.is_empty() {
            return self.notify_tr("No pages were chosen, so nothing was removed");
        }
        let (report, edit) = match self.session.plan_remove_recognized_text(id, &pages) {
            Ok(planned) => planned,
            Err(e) => return self.notify(refusal_text(&e)),
        };
        let refused: Vec<usize> = report.refused_pages().iter().map(|p| p + 1).collect();
        match edit {
            Some(edit) => {
                // The tab of the document that was counted, not whichever is showing now.
                let tab = self.views.iter().position(|v| v.id == id);
                if tab.is_some_and(|i| self.try_apply_edit_at(ctx, i, edit).is_ok()) {
                    self.notify(i18n::trn(
                        i18n::current(),
                        report.removed() as u64,
                        "Removed the recognized text from {n} page. Press Ctrl+Z to put it back.",
                        "Removed the recognized text from {n} pages. Press Ctrl+Z to put them back.",
                    ));
                }
            }
            None => self.notify_tr("Nothing was removed: there was no recognized text to remove on those pages"),
        }
        if let Some(why) = refused_sentence(
            &refused,
            "Page {pages} was left as it was. It cannot be cleared: {why}.",
            "Pages {pages} were left as they were. They cannot be cleared: {why}.",
        ) {
            self.notify(why);
        }
    }
}

/// Why the document cannot have its recognized text removed, in words for the person.
fn refusal_text(e: &EditError) -> String {
    match e {
        EditError::ReadOnly(why) if !why.is_empty() => why.clone(),
        EditError::ReadOnly(_) => tl!("This document is read-only, so its recognized text cannot be removed").to_string(),
        EditError::NotPermitted(_) => tl!("The document's security settings don't allow this change").to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_listed_as_ranges() {
        assert_eq!(page_list(&[4]), "4");
        assert_eq!(page_list(&[2, 4]), "2, 4");
        assert_eq!(page_list(&[2, 3, 4, 5, 9]), "2\u{2013}5, 9");
    }

    #[test]
    fn the_tally_counts_only_the_chosen_pages() {
        let out = [PageOutcome::Removed { this_app: true }, PageOutcome::Refused, PageOutcome::NoRecognizedText, PageOutcome::Refused];
        assert_eq!(Tally::of(&out, &[0, 1, 2, 3]), Tally { removable: 1, refused: vec![2, 4] });
        assert_eq!(Tally::of(&out, &[2]), Tally::default());
    }
}
