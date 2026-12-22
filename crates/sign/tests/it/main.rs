//! The crate's integration tests, linked into one test binary.

mod algorithms;
mod ber;
mod certify_first;
mod chain;
mod cms;
mod crypto;
mod encrypted_signing;
mod field_locks;
mod pdf;
mod revision_classification;
mod signed_structure;
mod store_keys;

use pdfcraft_cos::Document;
use pdfcraft_sign::{SignatureInfo, Time, TrustStore};

/// When the tests judge a signature that no trusted timestamp covers: a fixed time after every
/// date the tests sign, stamp or issue evidence at, and before their certificates expire, so a
/// test that expects Valid does not depend on the day it runs (review of #8046).
pub(crate) const JUDGED_AT: Time = Time { year: 2027, month: 1, day: 1, hour: 0, minute: 0, second: 0 };

/// [`pdfcraft_sign::signatures`], judged at [`JUDGED_AT`] instead of the system clock.
pub(crate) fn signatures(doc: &Document, bytes: &[u8], trust: &TrustStore) -> Vec<SignatureInfo> {
    pdfcraft_sign::pdf::list_cached_at(doc, bytes, trust, &pdfcraft_sign::DigestCache::default(), JUDGED_AT)
}
