//! Scan & OCR ▸ Straighten all pages: the run's state. Measuring and rotating happen on a worker
//! thread; the pages are put back one per frame, so progress shows as the run goes.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError};

use pdfcraft_engine::deskew::{DeskewInputs, Deskewed, Prepared};
use pdfcraft_engine::{DocId, Session};

enum Phase {
    /// A worker thread is measuring the pages.
    Measuring(Receiver<Vec<Prepared>>),
    /// The pages are measured; each frame puts one back.
    Applying(VecDeque<Prepared>),
}

/// One batch deskew in flight.
pub struct Job {
    id: DocId,
    total: usize,
    /// The document's edit generation as this run last left it: a page is only put back while the
    /// document is still the one that was measured, so an insert, a delete or an edit made while
    /// the run is going stops it instead of being overwritten.
    expected: u64,
    phase: Phase,
    applied: usize,
    fixed: Vec<(usize, f64)>,
    straight: usize,
    unmeasured: Vec<usize>,
    skipped: Vec<(usize, String)>,
    failed: Vec<(usize, String)>,
    /// Whether this run opened an undo group on its document: the pages it applies one per frame
    /// share one undo step until the run finishes or is cancelled.
    grouping: bool,
}

impl Job {
    /// Start measuring `inputs` on a worker thread, so the window keeps painting while it runs.
    pub fn new(id: DocId, inputs: DeskewInputs, total: usize, expected: u64) -> Self {
        // `std::thread::spawn` is not available on the web: measure here instead, and let the
        // dialog apply the pages one per frame as usual.
        #[cfg(target_arch = "wasm32")]
        let rx = {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(inputs.prepare(1));
            rx
        };
        #[cfg(not(target_arch = "wasm32"))]
        let rx = {
            let (tx, rx) = std::sync::mpsc::channel();
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
            std::thread::spawn(move || {
                let _ = tx.send(inputs.prepare(threads));
            });
            rx
        };
        Self {
            id,
            total,
            expected,
            phase: Phase::Measuring(rx),
            applied: 0,
            fixed: Vec::new(),
            straight: 0,
            unmeasured: Vec::new(),
            skipped: Vec::new(),
            failed: Vec::new(),
            grouping: false,
        }
    }

    /// Poll the worker, then put one measured page back. `Some(page)` when this frame changed a
    /// page's content, which the views showing the document have to be told about.
    pub fn step(&mut self, session: &mut Session) -> Option<usize> {
        if let Phase::Measuring(rx) = &self.phase {
            match rx.try_recv() {
                Ok(prepared) => self.phase = Phase::Applying(prepared.into()),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    // The worker died: finish the run rather than wait for a result that will
                    // never come, so the dialog can close.
                    self.cancel(session);
                    for page in self.applied..self.total {
                        self.failed.push((page + 1, "the measuring thread stopped".into()));
                    }
                    self.applied = self.total;
                    self.phase = Phase::Applying(VecDeque::new());
                    return None;
                }
            }
        }
        let Phase::Applying(ready) = &mut self.phase else { return None };
        if ready.is_empty() {
            return None;
        }
        // The document may have been edited or closed while the pages were measured: putting a
        // page back then would overwrite an edit, or land on whatever page now holds that index.
        let generation = session.get(self.id).map(|d| d.edit_generation());
        if generation != Some(self.expected) {
            self.cancel(session);
            let why = if generation.is_none() {
                "the document was closed while the pages were being straightened"
            } else {
                "the document changed while the pages were being straightened"
            };
            for page in self.applied..self.total {
                self.failed.push((page + 1, why.to_owned()));
            }
            self.applied = self.total;
            self.phase = Phase::Applying(VecDeque::new());
            return None;
        }
        let prepared = ready.pop_front()?;
        let page = prepared.page;
        let error = prepared.error.clone();
        // Open the run's undo group on its first page that can actually be placed. The pages
        // already applied when the run stops later (report closed, the document changed under it,
        // or an error) remain one undo entry for what was done.
        if matches!(prepared.outcome, Deskewed::Straightened(_)) && !self.grouping {
            session.begin_undo_group(self.id);
            self.grouping = true;
        }
        let mut changed = false;
        match session.apply_prepared(self.id, prepared) {
            Ok(Deskewed::Straightened(angle)) => {
                self.fixed.push((page + 1, angle));
                changed = true;
            }
            Ok(Deskewed::AlreadyStraight) => self.straight += 1,
            Ok(Deskewed::Unmeasured) => match error {
                Some(why) => self.skipped.push((page + 1, why)),
                None => self.unmeasured.push(page + 1),
            },
            Err(e) => self.failed.push((page + 1, e.to_string())),
        }
        self.applied += 1;
        self.expected = session.get(self.id).map(|d| d.edit_generation()).unwrap_or(self.expected);
        if self.applied >= self.total {
            self.cancel(session);
        }
        changed.then_some(page)
    }

    /// Stop the run, keeping the pages already applied as one undo step. Called when the report
    /// is dismissed or run finishes, and before dropping the run for any other reason.
    pub fn cancel(&mut self, session: &mut Session) {
        if self.grouping {
            session.end_undo_group(self.id);
            self.grouping = false;
        }
    }

    /// The document this run is working on.
    pub fn doc(&self) -> DocId {
        self.id
    }

    pub fn done(&self) -> bool {
        matches!(&self.phase, Phase::Applying(ready) if ready.is_empty() && self.applied >= self.total)
    }

    /// What the dialog shows: progress while it runs, then what was done.
    pub fn text(&self) -> String {
        let mut text = if matches!(self.phase, Phase::Measuring(_)) {
            format!("Measuring {total} page(s)…\n", total = self.total)
        } else if !self.done() {
            format!("Straightening page {} of {total}…\n", (self.applied + 1).min(self.total), total = self.total)
        } else {
            format!(
                "Straightened {fixed} of {total} page(s); {straight} already straight.\n",
                fixed = self.fixed.len(),
                total = self.total,
                straight = self.straight
            )
        };
        if !self.fixed.is_empty() {
            text.push_str("\nStraightened:\n");
            for (page, angle) in &self.fixed {
                text.push_str(&format!("  page {page}: {angle:.2}°\n"));
            }
        }
        if !self.unmeasured.is_empty() {
            text.push_str(&format!(
                "\nCheck by hand ({} page(s) where the skew could not be judged: full-page photographs, drawings or blank pages):\n",
                self.unmeasured.len()
            ));
            text.push_str(&format!("  {}\n", self.unmeasured.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")));
        }
        if !self.skipped.is_empty() {
            text.push_str(&format!("\nLeft alone ({} page(s)):\n", self.skipped.len()));
            for (page, why) in &self.skipped {
                text.push_str(&format!("  page {page}: {why}\n"));
            }
        }
        if !self.failed.is_empty() {
            text.push_str(&format!("\nCould not be read ({} page(s)):\n", self.failed.len()));
            for (page, why) in &self.failed {
                text.push_str(&format!("  page {page}: {why}\n"));
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// Two blank pages: nothing to straighten, so the run spends its time in the states the test
    /// cares about rather than in the measuring.
    const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

    #[test]
    fn a_document_edited_since_it_was_measured_is_left_alone() {
        let mut session = Session::new();
        let id = session.open("a.pdf", None, Arc::new(FIXTURE.to_vec()), None).expect("opens");
        let inputs = session.deskew_inputs(id, &[0, 1], 0.15).expect("inputs");
        // The generation the run was started at, one edit ahead: as if something changed the
        // document after its pages were measured.
        let changed = session.get(id).expect("open").edit_generation() + 1;
        let mut job = Job::new(id, inputs, 2, changed);
        // The pages are measured on a worker thread: step until it has answered.
        for _ in 0..400 {
            job.step(&mut session);
            if job.done() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(job.done(), "the run ends rather than waiting for a document that moved");
        assert!(job.text().contains("changed while the pages were being straightened"), "{}", job.text());
        assert_eq!(session.get(id).expect("open").can_undo(), None, "nothing was put back");
    }
}
