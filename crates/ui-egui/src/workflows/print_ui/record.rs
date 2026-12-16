//! The recording printer in the Print dialog: a printer-list entry that sends the job to
//! `pdfcraft_print::record` instead of a printer, and the window that shows what was recorded.
//! A recording is what PdfCraft submitted, never what a printer printed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use craft::host::queue::Priority;
use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Gap, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use egui::Ui;
use pdfcraft_engine::print::record::{Back, Fit, Pages, Recorder, Recording, SheetPlan, Sides};
use pdfcraft_engine::print::spool;

use crate::PdfCraftApp;

/// The recording printer's name in the printer list; no spooler queue can be named this.
pub(crate) const RECORDING_PRINTER: &str = "\u{1}recording";

/// The most sheets the window lists; the rest are counted.
const LISTED_SHEETS: usize = 500;

/// The most finished recordings that wait for the recording window, and the most submitted-page
/// bytes they hold together; past either a recording is refused, and says so, rather than held
/// without bound.
const MAX_WAITING: usize = 64;
const MAX_WAITING_BYTES: usize = 1 << 30;

/// The recording printer's entry as the printer list shows it.
pub(crate) fn recording_printer_label() -> &'static str {
    tl!("Recording printer (test: nothing is sent to a printer)")
}

/// The recording printer as a printer-list entry. Its two-sided choice is always offered: the
/// recording says which edge was asked for.
pub(crate) fn recording_printer() -> spool::Printer {
    spool::Printer { name: RECORDING_PRINTER.to_string(), default: false, two_sided: Some(true), description: String::new() }
}

/// Finished recordings by ticket, shared with the jobs that record them.
type Finished = Arc<Mutex<Vec<(u64, Arc<Recording>)>>>;

/// The recordings that finished but aren't shown yet, by ticket. Each job gets a recorder of its
/// own, so a recording is held only until its window closes and no session cap is reached.
#[derive(Default)]
pub(crate) struct Recordings {
    finished: Finished,
    /// How many jobs were recorded; the window's title counts them.
    shown: usize,
    /// Recordings that finished while another's window was open, oldest first, with their
    /// numbers. Each opens in turn as the window before it closes, so none is lost unsaved.
    waiting: VecDeque<(usize, Arc<Recording>)>,
}

impl Recordings {
    /// Whether `recording` can wait without passing the count or byte cap.
    fn has_room_for(&self, recording: &Recording) -> bool {
        let held = self.waiting.iter().fold(0usize, |sum, (_, r)| sum.saturating_add(r.pdf.len()));
        has_room(self.waiting.len(), held, recording.pdf.len())
    }
}

/// Whether one more recording of `adding` bytes can join `count` waiting ones holding `held`.
fn has_room(count: usize, held: usize, adding: usize) -> bool {
    count < MAX_WAITING && held.saturating_add(adding) <= MAX_WAITING_BYTES
}

/// What the person asked of the recording window, done by [`PdfCraftApp::recording_pass`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Save,
    Open,
}

/// One recording, shown read-only.
pub(crate) struct RecordingDialog {
    id: DialogId,
    number: usize,
    recording: Arc<Recording>,
    action: Option<Action>,
    /// How many recordings wait to open after this one.
    waiting: usize,
    form: (),
}

impl RecordingDialog {
    fn new(number: usize, recording: Arc<Recording>) -> Self {
        RecordingDialog { id: dialog_id("print-recording"), number, recording, action: None, waiting: 0, form: () }
    }
}

impl StackDialog for RecordingDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let RecordingDialog { number, recording, action, waiting, form, .. } = self;
        let title = crate::i18n::fmt(tl!("Recorded print job {n}"), &[("n", &number.to_string())]);
        let out = FormDialog::new(title, Bind::bound(form))
            .ok_label(tl!("Save recording…").to_string())
            .accept_stays_open(true)
            .cancel_label(tl!("Close").to_string())
            .alt_resets(false)
            .extra_buttons([FooterButton::new(tl!("Open submitted pages").to_string(), DialogRole::Other)])
            .shaped(|d| d.roomy(true))
            .show(ui, |ui, _, _| {
                Notice::new(
                    Tone::Info,
                    tl!("This is what PdfCraft submitted for printing: the prepared pages and the job settings. It does not show what the driver or the printer did with them. Nothing was sent to a printer.")
                        .to_string(),
                )
                .layout(NoticeLayout::Inline)
                .show(ui);
                if *waiting > 0 {
                    let text = crate::i18n::fmt(tl!("Recorded jobs waiting: {n}. Each opens when you close the window before it."), &[("n", &waiting.to_string())]);
                    Notice::new(Tone::Info, text).layout(NoticeLayout::Inline).show(ui);
                }
                show_settings(ui, recording);
                show_sheets(ui, recording);
                Text::new(tl!("Save recording… writes the settings and sheets above to a file on this computer, without the document's content or the printer's name. Nothing is uploaded.").to_string())
                    .role(TypeRole::Caption)
                    .shade(Shade::Muted)
                    .show(ui);
                true
            });
        match out.picked {
            Some(2) => *action = Some(Action::Open),
            Some(0) => *action = Some(Action::Save),
            _ => {}
        }
        if out.accepted.is_some() {
            *action = Some(Action::Save);
            None
        } else {
            out.closed.map(|_| DialogResult::Cancel)
        }
    }
}

/// One row of the settings group.
fn row(ui: &mut Ui, label: &str, value: String) {
    Field::new(label.to_string()).value(value.clone()).show(ui, |ui, _| {
        Text::new(value.clone()).role(TypeRole::BodyStrong).show(ui);
    });
}

fn show_settings(ui: &mut Ui, recording: &Recording) {
    let s = &recording.settings;
    FieldGroup::new(tl!("Settings")).gap(Gap::Stack).show(ui, |ui, _| {
        let copies =
            if s.copies > 1 && s.collate { crate::i18n::fmt(tl!("{n}, collated"), &[("n", &s.copies.to_string())]) } else { s.copies.to_string() };
        row(ui, tl!("Copies"), copies);
        row(ui, tl!("Two-sided"), sides_label(s.sides).to_string());
        let (paper, orientation) = paper_and_orientation(&recording.pages);
        row(ui, tl!("Paper"), paper);
        row(ui, tl!("Orientation"), orientation);
        let scale = match s.scaling {
            Fit::ActualSize => tl!("Actual size"),
            Fit::ShrinkToFit => tl!("Shrink to fit"),
            _ => tl!("Not recorded"),
        };
        row(ui, tl!("Scale"), scale.to_string());
        let colour = if s.grayscale || s.grey_pages { tl!("Grey") } else { tl!("Colour") };
        row(ui, tl!("Colour"), colour.to_string());
        let options = if s.options.is_empty() {
            tl!("None").to_string()
        } else {
            s.options
                .iter()
                .map(|o| match &o.value {
                    // The value is kept for page-layout options only.
                    Some(value) => format!("{}={value}", o.name),
                    None => o.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        row(ui, tl!("Driver options"), options);
        if s.driver_settings {
            row(ui, tl!("Printer's own settings"), tl!("Set, not recorded").to_string());
        }
    });
}

fn sides_label(sides: Sides) -> &'static str {
    match sides {
        Sides::OneSided => tl!("One-sided"),
        Sides::LongEdge => tl!("Flip on long edge"),
        Sides::ShortEdge => tl!("Flip on short edge"),
        _ => tl!("The printer's default"),
    }
}

/// Whether a page is wider than tall as it prints, after its rotation.
fn landscape(width: f64, height: f64, rotate: u32) -> bool {
    if rotate % 180 == 90 { height > width } else { width > height }
}

/// The paper, as the first page's size and whether the others differ, and the pages'
/// orientation, counted when they are mixed.
fn paper_and_orientation(pages: &Pages) -> (String, String) {
    let Pages::Read(pages) = pages else { return (tl!("Not recorded").to_string(), tl!("Not recorded").to_string()) };
    let Some(first) = pages.first() else { return (tl!("No pages").to_string(), tl!("No pages").to_string()) };
    // A page turned on the same paper is the same size: compare the short side, then the long.
    let size = |p: &pdfcraft_engine::print::record::Page| {
        let (w, h) = (p.width_mm.round(), p.height_mm.round());
        (w.min(h), w.max(h))
    };
    let mixed = pages.iter().any(|p| size(p) != size(first));
    let first_size = format!("{:.0} × {:.0} mm", first.width_mm, first.height_mm);
    let paper = if mixed { crate::i18n::fmt(tl!("{size} and other sizes"), &[("size", &first_size)]) } else { first_size };
    let wide = pages.iter().filter(|p| landscape(p.width_pt, p.height_pt, p.rotate)).count();
    let orientation = match (wide, pages.len().saturating_sub(wide)) {
        (0, _) => tl!("Portrait").to_string(),
        (_, 0) => tl!("Landscape").to_string(),
        (wide, tall) => {
            crate::i18n::fmt(tl!("Mixed: {tall} portrait, {wide} landscape"), &[("tall", &tall.to_string()), ("wide", &wide.to_string())])
        }
    };
    (paper, orientation)
}

fn show_sheets(ui: &mut Ui, recording: &Recording) {
    FieldGroup::new(tl!("Sheets")).gap(Gap::Stack).show(ui, |ui, _| match &recording.sheets {
        SheetPlan::Planned(sheets) => {
            for (n, sheet) in sheets.iter().take(LISTED_SHEETS).enumerate() {
                let front = (sheet.front + 1).to_string();
                let line = match sheet.back {
                    Back::Page(back) => crate::i18n::fmt(
                        tl!("Sheet {n} (copy {copy}): front page {front}, back page {back}"),
                        &[("n", &(n + 1).to_string()), ("copy", &sheet.copy.to_string()), ("front", &front), ("back", &(back + 1).to_string())],
                    ),
                    Back::Blank => crate::i18n::fmt(
                        tl!("Sheet {n} (copy {copy}): front page {front}, back blank"),
                        &[("n", &(n + 1).to_string()), ("copy", &sheet.copy.to_string()), ("front", &front)],
                    ),
                    _ => crate::i18n::fmt(
                        tl!("Sheet {n} (copy {copy}): page {front}, one-sided"),
                        &[("n", &(n + 1).to_string()), ("copy", &sheet.copy.to_string()), ("front", &front)],
                    ),
                };
                Text::new(line).show(ui);
            }
            if let Some(more) = sheets.len().checked_sub(LISTED_SHEETS).filter(|m| *m > 0) {
                Text::new(crate::i18n::fmt(tl!("… and {n} more sheets"), &[("n", &more.to_string())])).shade(Shade::Muted).show(ui);
            }
        }
        SheetPlan::Unknown(why) => {
            Text::new(crate::i18n::fmt(tl!("How the pages fall on sheets isn't known: {why}"), &[("why", why)])).show(ui);
        }
        _ => {}
    });
}

impl PdfCraftApp {
    /// Records the print-ready `bytes` off the UI thread; [`PdfCraftApp::recording_finished`]
    /// shows the recording when the job reports.
    pub(crate) fn record_print_job(&mut self, bytes: Vec<u8>, mut job: spool::Job) -> Result<super::PrintStart, String> {
        let finished = self.print_tasks.recordings.finished.clone();
        let ticket = self.print_tasks.next_ticket;
        self.print_tasks.next_ticket = ticket.wrapping_add(1);
        let count = Arc::new(crate::JobCount::default());
        let cancel = count.clone();
        self.print_tasks.jobs.submit(ticket, Priority::VISIBLE, move |_| {
            pdfcraft_engine::guard(|| {
                let stopped = || tl!("the recording was cancelled").to_string();
                if cancel.cancelled() {
                    return Err(stopped());
                }
                // The same copy a printer would get: grey pages and, on Windows, renamed fonts.
                let bytes = pdfcraft_engine::spooler::spooler_copy(bytes, &mut job, false);
                if cancel.cancelled() {
                    return Err(stopped());
                }
                let recording = pdfcraft_engine::print::record::record(&bytes, &job, &Recorder::default()).map_err(|e| e.to_string())?;
                // Checked under the lock `cancel_recordings` clears under, so a cancelled job's
                // recording is never kept.
                let mut done = finished.lock().map_err(|_| tl!("the print job stopped unexpectedly").to_string())?;
                if cancel.cancelled() {
                    return Err(stopped());
                }
                done.push((ticket, recording));
                Ok(String::new())
            })
            .unwrap_or_else(|_| Err(tl!("the print job stopped unexpectedly").to_string()))
        });
        self.print_tasks.running.push(super::RunningPrint { ticket, printer: RECORDING_PRINTER.to_string(), count });
        self.show_print_progress(RECORDING_PRINTER, None);
        Ok(super::PrintStart::Sent)
    }

    /// Cancels every recording under way: each stops at its next step and keeps nothing, and its
    /// answer is ignored. Print jobs to real printers go on.
    pub(crate) fn cancel_recordings(&mut self) {
        let (cancelled, running): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.print_tasks.running).into_iter().partition(|r| r.printer == RECORDING_PRINTER);
        self.print_tasks.running = running;
        if cancelled.is_empty() {
            return;
        }
        for job in &cancelled {
            job.count.cancel();
        }
        if let Ok(mut done) = self.print_tasks.recordings.finished.lock() {
            done.retain(|(ticket, _)| cancelled.iter().all(|c| c.ticket != *ticket));
        }
        self.notify(tl!("Recording cancelled; nothing was recorded").to_string());
        match self.print_tasks.running.first() {
            Some(oldest) => {
                let (printer, sheets) = (oldest.printer.clone(), oldest.count.read());
                self.show_print_progress(&printer, Some(sheets));
            }
            None => crate::notices::end_progress(self, crate::notices::ProgressKey::Print),
        }
    }

    /// The recording job `ticket` reported: show its recording, or say why there is none.
    pub(crate) fn recording_finished(&mut self, ticket: u64, result: Result<String, String>) {
        let recording = self.print_tasks.recordings.finished.lock().ok().and_then(|mut done| {
            let at = done.iter().position(|(t, _)| *t == ticket)?;
            Some(done.remove(at).1)
        });
        match (result, recording) {
            (Ok(_), Some(recording)) => {
                // The host keeps one recording window, so a recording that finishes while one is
                // open waits for it to close instead of replacing it.
                let open = self.dialogs.is_open::<RecordingDialog>();
                if open && !self.print_tasks.recordings.has_room_for(&recording) {
                    self.notify_error(
                        tl!("Couldn't keep a recorded print job: too many recordings are waiting. Close the recording window first.").to_string(),
                    );
                    return;
                }
                self.print_tasks.recordings.shown = self.print_tasks.recordings.shown.saturating_add(1);
                let number = self.print_tasks.recordings.shown;
                if open {
                    self.print_tasks.recordings.waiting.push_back((number, recording));
                    self.notify(crate::i18n::fmt(
                        tl!("Recorded print job {n}; nothing was sent to a printer. It opens when you close the recording window."),
                        &[("n", &number.to_string())],
                    ));
                } else {
                    self.notify(crate::i18n::fmt(tl!("Recorded print job {n}; nothing was sent to a printer"), &[("n", &number.to_string())]));
                    crate::dialogs::host::open(self, RecordingDialog::new(number, recording));
                }
            }
            (Err(e), _) => self.notify_error(crate::i18n::fmt(tl!("Couldn't record the print job: {e}"), &[("e", &e)])),
            (Ok(_), None) => self.notify_error(tl!("Couldn't record the print job").to_string()),
        }
    }

    /// Does what the open recording window was asked: save its summary, or open its pages. With
    /// no window open, opens the oldest waiting recording.
    pub(crate) fn recording_pass(&mut self, ctx: &egui::Context) {
        // A closed window's answer carries nothing; dropping it keeps the host's results short.
        let _ = self.dialogs.take::<RecordingDialog>();
        if !self.dialogs.is_open::<RecordingDialog>()
            && let Some((number, recording)) = self.print_tasks.recordings.waiting.pop_front()
        {
            crate::dialogs::host::open(self, RecordingDialog::new(number, recording));
        }
        let waiting = self.print_tasks.recordings.waiting.len();
        let Some(dialog) = self.dialogs.get_mut::<RecordingDialog>() else { return };
        dialog.waiting = waiting;
        let Some(action) = dialog.action.take() else { return };
        let number = dialog.number;
        match action {
            Action::Open => {
                let pdf = dialog.recording.pdf.clone();
                let name = crate::i18n::fmt(tl!("Recorded print job {n} (submitted pages).pdf"), &[("n", &number.to_string())]);
                if let Err(e) = self.open_bytes(ctx, &name, None, pdf) {
                    self.notify_error(e);
                }
            }
            Action::Save => {
                let summary = dialog.recording.summary_json();
                let request =
                    craft::host::PickRequest::save("print-recording").file_name(format!("print-recording-{number}.json")).filter("JSON", &["json"]);
                self.pick_file(request, None, move |app, _, picked| {
                    let Some(path) = picked.first_path() else { return };
                    match app.host.files().write(&path, summary.as_bytes(), craft::host::WriteIntent::SaveAs) {
                        Ok(_) => app.notify_fmt("Saved the recording to {path}", &[("path", &path.display().to_string())]),
                        Err(e) => app.notify_fmt("Could not save: {e}", &[("e", &e.to_string())]),
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
