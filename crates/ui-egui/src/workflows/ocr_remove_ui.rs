//! Scan & OCR ▸ Remove recognized text…: take the invisible text an earlier recognition added off
//! the chosen pages. The dialog counts what can and cannot go before anything is done, and the
//! result names every page that was left alone, with the reason.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft::pages::PageRange;
use craft::pages::ui::{PageRangeChoices, PageRangeOptions};
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::ocr::remove::{PageOutcome, PageResult, REFUSED_WHY, RecognizedTextPages, RemoveReport};
use pdfcraft_engine::{DocId, EditError};
use web_time::Instant;

use crate::PdfCraftApp;
use crate::i18n;

const KEY: &str = "ocr.remove_text";

/// How long one frame spends reading pages for the count; at least one page is read each time.
const COUNT_BUDGET: Duration = Duration::from_millis(6);

/// What each page of the document holds, read only for the pages somebody chose, a few at a time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Counts(Vec<Option<PageOutcome>>);

impl Counts {
    fn new(pages: usize) -> Self {
        Self(vec![None; pages])
    }

    /// Reads the unread ones of `pages` with `read` until `budget` is spent (always one at least),
    /// and says whether it read any. A page read is never read again.
    fn fill(&mut self, pages: &[usize], budget: Duration, mut read: impl FnMut(usize) -> PageOutcome) -> bool {
        let start = Instant::now();
        let mut any = false;
        for &page in pages {
            if let Some(slot) = self.0.get_mut(page).filter(|slot| slot.is_none()) {
                *slot = Some(read(page));
                any = true;
                if start.elapsed() >= budget {
                    break;
                }
            }
        }
        any
    }

    /// What the chosen pages hold as a report, once every one of them has been read.
    fn report(&self, pages: &[usize]) -> Option<RemoveReport> {
        let mut chosen = pages.to_vec();
        chosen.sort_unstable();
        chosen.dedup();
        let pages = chosen
            .into_iter()
            .map(|page| self.0.get(page).copied().flatten().map(|outcome| PageResult { page, outcome }))
            .collect::<Option<Vec<_>>>()?;
        Some(RemoveReport { pages })
    }
}

/// What was counted for `pages`, when it still holds: the document is still open at the state it
/// was counted in (`current`) and every chosen page was read.
fn reusable(counts: &Counts, current: bool, pages: &[usize]) -> Option<RemoveReport> {
    current.then(|| counts.report(pages)).flatten()
}

/// What a chosen set of pages holds, for the dialog's summary and the result notice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Tally {
    removable: usize,
    /// 1-based pages that have invisible text that cannot all come off.
    refused: Vec<usize>,
    /// Chosen pages not read yet.
    pending: usize,
}

impl Tally {
    /// Counts `pages` (0-based) against what each page of the document holds so far.
    fn of(counts: &Counts, pages: &[usize]) -> Self {
        let mut t = Self::default();
        for &p in pages {
            match counts.0.get(p) {
                Some(Some(PageOutcome::Removed { .. })) => t.removable += 1,
                Some(Some(PageOutcome::Refused)) => t.refused.push(p + 1),
                Some(Some(PageOutcome::NoRecognizedText)) | None => {}
                Some(None) => t.pending += 1,
            }
        }
        t
    }

    /// Why Remove is off for these pages, in words for the person.
    fn off_reason(&self) -> &'static str {
        if self.pending > 0 {
            tl!("The recognized text on these pages is still being counted")
        } else if !self.refused.is_empty() {
            tl!("The recognized text on these pages cannot be removed")
        } else {
            tl!("There is no recognized text to remove on these pages")
        }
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
    Some(i18n::fmt(&template, &[("pages", &page_list(refused)), ("why", i18n::t(REFUSED_WHY))]))
}

/// The dialog's summary of `tally`: what will go and what cannot.
fn summary(tally: &Tally) -> String {
    if tally.pending > 0 {
        return tl!("Counting the recognized text on these pages…").to_string();
    }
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
fn remove_dialog<'a>(fields: &'a mut DialogFields, counts: &Counts, current: usize) -> ParamDialog<'a> {
    let count = counts.0.len();
    let pages = PageRangeOptions::value(fields, "range").unwrap_or_default().pages(count, current, &[]);
    let tally = Tally::of(counts, &pages);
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
        .ok_enabled(tally.removable > 0 && tally.pending == 0);
    if tally.removable == 0 || tally.pending > 0 {
        d = d.ok_reason(Label::from(tally.off_reason()));
    }
    d
}

/// The document and page a Remove recognized text dialog was opened on, and the state of that
/// document when it was counted. Confirming acts on this document, whichever tab is active by then.
#[derive(Clone, Debug)]
pub(crate) struct RemoveTarget {
    doc: DocId,
    current: usize,
    /// The document's pages in that state, found once for the whole count.
    pages: Arc<RecognizedTextPages>,
    /// What has been read of the pages so far, shared with the open dialog that shows it.
    counts: Arc<Mutex<Counts>>,
}

impl RemoveTarget {
    /// Reads more of the pages `fields` choose, for at most `budget`; whether any was read,
    /// so the summary already on screen is out of date.
    fn count(&self, session: &pdfcraft_engine::Session, fields: &DialogFields, budget: Duration) -> bool {
        let Ok(mut counts) = self.counts.lock() else { return false };
        let pages = PageRangeOptions::value(fields, "range").unwrap_or_default().pages(counts.0.len(), self.current, &[]);
        counts.fill(&pages, budget, |page| session.recognized_text_on(&self.pages, page))
    }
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

    /// Opens the dialog over `doc` with `fields`, remembering what it was opened on. The pages are
    /// read as they are chosen, a few each frame, not all before the dialog shows.
    fn open_remove_dialog(&mut self, ctx: &egui::Context, doc: DocId, current: usize, fields: DialogFields) {
        if let Err(e) = self.session.check_remove_allowed(doc) {
            return self.notify(refusal_text(&e));
        }
        let Some(pages) = self.session.get(doc).map(|d| d.info.pages.len()) else { return };
        let Ok(found) = self.session.recognized_text_pages(doc) else { return };
        let counts = Arc::new(Mutex::new(Counts::new(pages)));
        let target = RemoveTarget { doc, current, pages: Arc::new(found), counts: Arc::clone(&counts) };
        target.count(&self.session, &fields, COUNT_BUDGET);
        let dialog = HostedParamDialog::new(ctx, KEY, fields, move |f| {
            let seen = counts.lock().map(|c| c.clone()).unwrap_or_default();
            remove_dialog(f, &seen, current)
        });
        crate::dialogs::host::open(self, dialog);
        self.remove_text_target = Some(target);
        // One that replaces another opens after this frame was drawn, so it needs a frame to show in.
        ctx.request_repaint();
    }

    /// While the dialog is open, keeps its count true to the document it was opened on: changed
    /// meanwhile (a recognition landing, an undo), it is counted again with the same choices; closed,
    /// it is closed too.
    fn refresh_remove_dialog(&mut self, ctx: &egui::Context) {
        let Some(target) = self.remove_text_target.clone() else { return };
        let id = dialog_id(KEY);
        let Some(fields) = self.dialogs.get_by_id::<HostedParamDialog>(id).map(|d| d.fields().clone()) else {
            self.remove_text_target = None;
            return;
        };
        if target.pages.is_current(&self.session) {
            // The dialog is drawn before this runs, so what was read now shows in the next frame.
            if target.count(&self.session, &fields, COUNT_BUDGET) {
                ctx.request_repaint();
            }
            return;
        }
        // Cancelled now (its answer discarded), so the id is free for the dialog that replaces it.
        self.dialogs.cancel_by_id(ctx, id);
        let _ = self.dialogs.take_by_id::<HostedParamDialog>(id);
        self.remove_text_target = None;
        if self.session.get(target.doc).is_some() {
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
        let Some(RemoveTarget { doc: id, current, pages: found, counts }) = target else { return };
        let Some(count) = self.session.get(id).map(|d| d.info.pages.len()) else {
            return self.notify_tr("The document was closed, so nothing was removed");
        };
        let pages = PageRangeOptions::value(&result.fields, "range").unwrap_or_default().pages(count, current, &[]);
        if pages.is_empty() {
            return self.notify_tr("No pages were chosen, so nothing was removed");
        }
        // What the dialog counted stands while the document is as it was then; otherwise (or when
        // some chosen page was not read) the pages are read again.
        let counted = counts.lock().ok().and_then(|c| reusable(&c, found.is_current(&self.session), &pages));
        let planned = match counted {
            Some(report) => self.session.check_remove_allowed(id).map(|()| {
                let edit = report.edit();
                (report, edit)
            }),
            None => self.session.plan_remove_recognized_text(id, &pages),
        };
        let (report, edit) = match planned {
            Ok(planned) => planned,
            Err(e) => return self.notify(refusal_text(&e)),
        };
        let refused: Vec<usize> = report.refused_pages().iter().map(|p| p + 1).collect();
        match edit {
            Some(edit) => {
                // The tab of the document that was counted, not whichever is showing now.
                let tab = self.views.iter().position(|v| v.id == id);
                if let Some(i) = tab.filter(|&i| self.try_apply_edit_at(ctx, i, edit).is_ok()) {
                    // The notice names Ctrl+Z, which acts on the active tab: bring that one forward.
                    self.active = Some(i);
                    self.notify(i18n::trn(
                        i18n::current(),
                        report.removed() as u64,
                        "Removed the recognized text from {n} page. Press Ctrl+Z to put it back.",
                        "Removed the recognized text from {n} pages. Press Ctrl+Z to put them back.",
                    ));
                }
            }
            // Refused pages are named below; saying there was no text to remove would contradict that.
            None if refused.is_empty() => self.notify_tr("Nothing was removed: there was no recognized text to remove on those pages"),
            None => {}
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

    fn counted(outcomes: &[Option<PageOutcome>]) -> Counts {
        Counts(outcomes.to_vec())
    }

    #[test]
    fn the_tally_counts_only_the_chosen_pages() {
        let out = counted(&[
            Some(PageOutcome::Removed { this_app: true }),
            Some(PageOutcome::Refused),
            Some(PageOutcome::NoRecognizedText),
            Some(PageOutcome::Refused),
            None,
        ]);
        assert_eq!(Tally::of(&out, &[0, 1, 2, 3]), Tally { removable: 1, refused: vec![2, 4], pending: 0 });
        assert_eq!(Tally::of(&out, &[2]), Tally::default());
        assert_eq!(Tally::of(&out, &[4, 0]), Tally { removable: 1, refused: vec![], pending: 1 });
    }

    #[test]
    fn the_reason_remove_is_off_says_what_is_true_of_the_pages() {
        let refused = Tally { refused: vec![4], ..Tally::default() };
        assert!(!refused.off_reason().contains("There is no recognized text"), "text that must stay is not no text");
        assert!(Tally::default().off_reason().contains("There is no recognized text"));
        assert!(Tally { pending: 2, ..refused }.off_reason().contains("counted"));
    }

    #[test]
    fn the_count_is_reused_only_for_the_state_it_was_made_in_and_pages_all_read() {
        let counts = counted(&[Some(PageOutcome::Refused), None, Some(PageOutcome::Removed { this_app: false })]);
        let used = reusable(&counts, true, &[2, 0]).expect("same state, pages read");
        assert_eq!(used.pages.iter().map(|p| p.page).collect::<Vec<_>>(), [0, 2]);
        assert!(reusable(&counts, false, &[0]).is_none(), "the document changed or was closed since");
        assert!(reusable(&counts, true, &[0, 1]).is_none(), "page 2 was not read");
    }

    #[test]
    fn only_the_chosen_pages_are_read_a_page_at_a_time_and_none_twice() {
        let mut counts = Counts::new(6);
        let mut read = Vec::new();
        let mut once = |page: usize| {
            read.push(page);
            PageOutcome::NoRecognizedText
        };
        // A spent budget still reads one page a time.
        for _ in 0..3 {
            assert!(counts.fill(&[1, 2, 4], Duration::ZERO, &mut once));
        }
        assert!(!counts.fill(&[1, 2, 4], Duration::ZERO, &mut once), "nothing was left to read");
        assert_eq!(read, [1, 2, 4], "pages not chosen are not read, and a page read is not read again");
        assert_eq!(Tally::of(&counts, &[0, 1]).pending, 1);
        assert!(counts.report(&[0, 1]).is_none(), "an unread page makes no report");
        let report = counts.report(&[4, 1, 1]).unwrap();
        assert_eq!(report.pages.iter().map(|p| p.page).collect::<Vec<_>>(), [1, 4]);
    }

    /// The dialog is drawn before the count reads more pages, so reading the last of them must ask
    /// for one more frame or the summary stays at "Counting…"; with all read, nothing is asked for.
    #[test]
    fn reading_the_last_pages_asks_for_the_frame_that_shows_the_count() {
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "blank.pdf", None, bytes.to_vec()).unwrap();
        app.open_remove_recognized_text(&ctx);
        let mut pass = |unread: bool| {
            if unread {
                *app.remove_text_target.as_ref().unwrap().counts.lock().unwrap() = Counts::new(1);
            }
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.refresh_remove_dialog(ui.ctx()));
            out.textures_delta.clear();
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero()
        };
        for _ in 0..4 {
            pass(false);
        }
        assert!(!pass(false), "nothing left to read asks for nothing");
        assert!(pass(true), "the only page was read, after the dialog was drawn");
        // egui carries a request into the pass after it as well; the one after that is quiet again.
        pass(false);
        assert!(!pass(false));
        // An edit meanwhile replaces the dialog, also after it was drawn.
        let doc = app.remove_text_target.as_ref().unwrap().doc;
        app.session.apply(doc, pdfcraft_engine::Edit::SetInfo { key: "Title".into(), value: "New".into() }).unwrap();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| app.refresh_remove_dialog(ui.ctx()));
        assert!(out.viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero(), "the new dialog was not drawn yet");
    }

    /// A save replaces the object graph the dialog's pages were found in: it counts again once, on
    /// pages found in the new graph, and then stays quiet instead of counting every frame.
    #[test]
    fn a_save_under_the_open_dialog_makes_it_count_again_once() {
        let mut app = PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "blank.pdf", None, bytes.to_vec()).unwrap();
        app.open_remove_recognized_text(&ctx);
        let before = Arc::clone(&app.remove_text_target.as_ref().unwrap().pages);
        let doc = app.remove_text_target.as_ref().unwrap().doc;
        let saved = app.session.save_full_bytes(doc).unwrap();
        app.session.mark_saved(doc, saved, None).unwrap();
        fn pass(app: &mut PdfCraftApp, ctx: &egui::Context) {
            ctx.run_ui(egui::RawInput::default(), |ui| app.refresh_remove_dialog(ui.ctx())).textures_delta.clear();
        }
        pass(&mut app, &ctx);
        pass(&mut app, &ctx);
        let target = app.remove_text_target.as_ref().unwrap();
        assert!(!Arc::ptr_eq(&before, &target.pages), "the pages were found again");
        assert!(target.pages.is_current(&app.session), "in the document as saved");
        let again = Arc::clone(&target.pages);
        pass(&mut app, &ctx);
        pass(&mut app, &ctx);
        assert!(Arc::ptr_eq(&again, &app.remove_text_target.as_ref().unwrap().pages), "and not again after that");
    }
}
