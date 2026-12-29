//! Browser prints handed over: the one fallback PDF kept for a failed print, tied to its job id.
//! A failure reports the job's own `action_ran` flag, carried with the job rather than kept here.

use std::sync::Arc;

use super::refusal::PrintRefusal;

/// A print-ready PDF and its name.
pub(super) type Fallback = (String, Arc<Vec<u8>>);

/// What a failed print reports.
pub(super) struct WebFailure {
    pub refusal: PrintRefusal,
    pub fallback: Option<Fallback>,
}

/// Job ids, and the fallback PDF of the print whose iframe is the one still in the page.
#[derive(Default)]
pub(super) struct WebJobs {
    next: u64,
    fallback: Option<(u64, Fallback)>,
}

impl WebJobs {
    /// A new job's id.
    pub(super) fn start(&mut self) -> u64 {
        let id = self.next;
        self.next = id.wrapping_add(1);
        id
    }

    /// Job `id` is handed to the browser, replacing the previous print's frame: keep its PDF for a download
    /// if it fails, and release the previous job's.
    pub(super) fn hand_over(&mut self, id: u64, fallback: Fallback) {
        self.fallback = Some((id, fallback));
    }

    /// Job `id` failed with `error`; `action_ran` is the flag it was started with. The fallback is returned
    /// only while `id` is still the retained job, and is released.
    pub(super) fn fail(&mut self, id: u64, action_ran: bool, error: String) -> WebFailure {
        let fallback = match self.fallback.take() {
            Some((kept, fallback)) if kept == id => Some(fallback),
            other => {
                self.fallback = other;
                None
            }
        };
        WebFailure { refusal: PrintRefusal::after(error, action_ran), fallback }
    }

    #[cfg(test)]
    fn retained(&self) -> Option<u64> {
        self.fallback.as_ref().map(|(id, _)| *id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf(name: &str) -> Fallback {
        (name.to_string(), Arc::new(name.as_bytes().to_vec()))
    }

    /// A is handed over, B is still being prepared: A's failure keeps A's flag and A's PDF.
    fn staggered(a_ran: bool, b_ran: bool) {
        let mut jobs = WebJobs::default();
        let a = jobs.start();
        jobs.hand_over(a, pdf("a"));
        let b = jobs.start();
        let failed_a = jobs.fail(a, a_ran, "boom".into());
        assert_eq!(failed_a.refusal.after_action(), a_ran);
        assert_eq!(failed_a.fallback.map(|f| f.0), Some("a".to_string()));
        jobs.hand_over(b, pdf("b"));
        let failed_b = jobs.fail(b, b_ran, "boom".into());
        assert_eq!(failed_b.refusal.after_action(), b_ran);
        assert_eq!(failed_b.fallback.map(|f| f.0), Some("b".to_string()));
    }

    #[test]
    fn failure_follows_its_own_job_not_the_latest() {
        staggered(true, false);
        staggered(false, true);
    }

    /// A late failure from a replaced job still reports its own flag, and offers no download.
    fn late_after_replacement(action_ran: bool) {
        let mut jobs = WebJobs::default();
        let first = jobs.start();
        jobs.hand_over(first, pdf("first"));
        for _ in 0..20 {
            let id = jobs.start();
            jobs.hand_over(id, pdf("later"));
        }
        let late = jobs.fail(first, action_ran, "late".into());
        assert_eq!(late.refusal.after_action(), action_ran);
        assert!(late.fallback.is_none());
        assert!(jobs.retained().is_some(), "the current job's PDF is untouched");
    }

    #[test]
    fn a_late_failure_after_replacement_reports_that_the_action_ran() {
        late_after_replacement(true);
    }

    #[test]
    fn a_late_failure_after_replacement_does_not_claim_the_action_ran() {
        late_after_replacement(false);
    }

    #[test]
    fn at_most_one_fallback_is_retained() {
        let mut jobs = WebJobs::default();
        let mut last = 0;
        for _ in 0..5 {
            last = jobs.start();
            jobs.hand_over(last, pdf("x"));
            assert_eq!(jobs.retained(), Some(last));
        }
        assert!(jobs.fail(last, true, "x".into()).fallback.is_some());
        assert_eq!(jobs.retained(), None, "a reported failure releases the bytes");
        let again = jobs.fail(last, true, "x".into());
        assert!(again.fallback.is_none() && again.refusal.after_action());
    }
}
