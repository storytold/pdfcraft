//! Scan & OCR ▸ Remove recognized text…: take the invisible text an earlier recognition added off
//! the chosen pages. The dialog counts what can and cannot go before anything is done, and the
//! result names every page that was left alone, with the reason.

use craft::pages::PageRange;
use craft::pages::ui::{PageRangeChoices, PageRangeOptions};
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::EditError;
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
        while j + 1 < pages.len() && pages[j + 1] == pages[j] + 1 {
            j += 1;
        }
        parts.push(if j > i { format!("{}\u{2013}{}", pages[i], pages[j]) } else { pages[i].to_string() });
        i = j + 1;
    }
    parts.join(", ")
}

/// "Page 4 cannot be cleared: <why>" in the number the pages call for; `None` when none were refused.
fn refused_sentence(refused: &[usize], template_one: &str, template_many: &str) -> Option<String> {
    let template = match refused.len() {
        0 => return None,
        1 => template_one,
        _ => template_many,
    };
    Some(i18n::fmt(template, &[("pages", &page_list(refused)), ("why", REFUSED_WHY)]))
}

/// The dialog's summary of `tally`: what will go and what cannot.
fn summary(tally: &Tally) -> String {
    let n = tally.removable.to_string();
    let mut lines = vec![match tally.removable {
        0 => tl!("None of these pages has recognized text that can be removed.").to_string(),
        1 => tl!("1 page has recognized text you can remove.").to_string(),
        _ => i18n::fmt(tl!("{n} pages have recognized text you can remove."), &[("n", &n)]),
    }];
    lines.extend(refused_sentence(&tally.refused, tl!("Page {pages} cannot be cleared: {why}."), tl!("Pages {pages} cannot be cleared: {why}.")));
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

impl PdfCraftApp {
    /// Opens the dialog on the active document, or says why it cannot be used on it.
    pub(crate) fn open_remove_recognized_text(&mut self, ctx: &egui::Context) {
        let Some((vi, id)) = self.active_ids() else { return };
        let outcomes = match self.session.plan_remove_recognized_text(id, &[]) {
            Ok((report, _)) => report.pages.iter().map(|p| p.outcome).collect::<Vec<_>>(),
            Err(e) => return self.notify(refusal_text(&e)),
        };
        let current = self.views[vi].current();
        let mut fields = DialogFields::new();
        fields.set("range", PageRangeOptions::field_value(&PageRange::default()));
        let dialog = HostedParamDialog::new(ctx, KEY, fields, move |f| remove_dialog(f, &outcomes, current));
        crate::dialogs::host::open(self, dialog);
    }

    /// Removes the text when the dialog was answered with Remove.
    pub(crate) fn remove_recognized_text_pass(&mut self, ctx: &egui::Context) {
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let Some((vi, id)) = self.active_ids() else { return };
        let count = self.session.get(id).map_or(0, |d| d.info.pages.len());
        let pages = PageRangeOptions::value(&result.fields, "range").unwrap_or_default().pages(count, self.views[vi].current(), &[]);
        let (report, edit) = match self.session.plan_remove_recognized_text(id, &pages) {
            Ok(planned) => planned,
            Err(e) => return self.notify(refusal_text(&e)),
        };
        let refused: Vec<usize> = report.refused_pages().iter().map(|p| p + 1).collect();
        match edit {
            Some(edit) => {
                if self.apply_edit(ctx, edit) {
                    let n = report.removed().to_string();
                    self.notify(match report.removed() {
                        1 => tl!("Removed the recognized text from 1 page. Press Ctrl+Z to put it back.").to_string(),
                        _ => i18n::fmt(tl!("Removed the recognized text from {n} pages. Press Ctrl+Z to put them back."), &[("n", &n)]),
                    });
                }
            }
            None => self.notify_tr("There was no recognized text to remove on those pages"),
        }
        if let Some(why) = refused_sentence(
            &refused,
            tl!("Page {pages} was left as it was. It cannot be cleared: {why}."),
            tl!("Pages {pages} were left as they were. They cannot be cleared: {why}."),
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
