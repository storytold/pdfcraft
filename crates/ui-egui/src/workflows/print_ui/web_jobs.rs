//! The browser prints that were handed over, each with what it needs to report a failure: whether the document's
//! Will Print action had run, and the print-ready PDF to download instead.

use std::collections::VecDeque;
use std::sync::Arc;

use super::refusal::PrintRefusal;

/// The most handed-over prints remembered. The browser reports success to nobody, so the oldest is dropped.
const MAX_PENDING: usize = 8;

/// A print-ready PDF and its name.
pub(super) type Fallback = (String, Arc<Vec<u8>>);

struct Entry {
    id: u64,
    action_ran: bool,
    fallback: Option<Fallback>,
}

/// What a failed print reports, from that print's own record.
pub(super) struct WebFailure {
    pub refusal: PrintRefusal,
    pub fallback: Option<Fallback>,
}

/// Records of browser prints, by job id.
#[derive(Default)]
pub(super) struct WebJobs {
    next: u64,
    pending: VecDeque<Entry>,
}

impl WebJobs {
    /// A new job's id, with `action_ran` kept for it.
    pub(super) fn start(&mut self, action_ran: bool) -> u64 {
        let id = self.next;
        self.next = id.checked_add(1).unwrap_or_else(|| {
            self.pending.clear();
            0
        });
        while self.pending.len() >= MAX_PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back(Entry { id, action_ran, fallback: None });
        id
    }

    /// Keep the print-ready PDF of job `id` for a download if it fails.
    pub(super) fn set_fallback(&mut self, id: u64, fallback: Fallback) {
        if let Some(entry) = self.pending.iter_mut().find(|e| e.id == id) {
            entry.fallback = Some(fallback);
        }
    }

    /// Job `id` was replaced before it was handed over: forget it.
    pub(super) fn finish(&mut self, id: u64) {
        self.pending.retain(|e| e.id != id);
    }

    /// Job `id` failed with `error`: its refusal and fallback, and the job is forgotten. A job no longer
    /// remembered (dropped as too old, or already reported) has neither the flag nor a fallback.
    pub(super) fn fail(&mut self, id: u64, error: String) -> WebFailure {
        let entry = self.pending.iter().position(|e| e.id == id).and_then(|at| self.pending.remove(at));
        match entry {
            Some(e) => WebFailure { refusal: PrintRefusal::after(error, e.action_ran), fallback: e.fallback },
            None => WebFailure { refusal: PrintRefusal::after(error, false), fallback: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf(name: &str) -> Fallback {
        (name.to_string(), Arc::new(name.as_bytes().to_vec()))
    }

    /// A reports after B started: A's failure keeps A's flag and A's PDF, B's keeps B's.
    fn staggered(a_ran: bool, b_ran: bool) {
        let mut jobs = WebJobs::default();
        let a = jobs.start(a_ran);
        jobs.set_fallback(a, pdf("a"));
        let b = jobs.start(b_ran);
        jobs.set_fallback(b, pdf("b"));
        let failed_a = jobs.fail(a, "boom".into());
        assert_eq!(failed_a.refusal.after_action(), a_ran);
        assert_eq!(failed_a.fallback.map(|f| f.0), Some("a".to_string()));
        let failed_b = jobs.fail(b, "boom".into());
        assert_eq!(failed_b.refusal.after_action(), b_ran);
        assert_eq!(failed_b.fallback.map(|f| f.0), Some("b".to_string()));
    }

    #[test]
    fn failure_follows_its_own_job_not_the_latest() {
        staggered(true, false);
        staggered(false, true);
    }

    #[test]
    fn a_reported_or_forgotten_job_claims_nothing() {
        let mut jobs = WebJobs::default();
        let a = jobs.start(true);
        assert!(jobs.fail(a, "x".into()).refusal.after_action());
        let again = jobs.fail(a, "x".into());
        assert!(!again.refusal.after_action() && again.fallback.is_none());
        let replaced = jobs.start(true);
        jobs.finish(replaced);
        assert!(!jobs.fail(replaced, "x".into()).refusal.after_action());
        let first = jobs.start(true);
        for _ in 0..MAX_PENDING {
            jobs.start(true);
        }
        assert!(jobs.fail(first, "x".into()).fallback.is_none());
    }
}
