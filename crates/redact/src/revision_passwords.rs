// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Password-field values that an earlier saved revision of a file still stores.
//!
//! ISO 32000-1 12.7.4.3 (Table 228, bit 14): a reader should never store the value of a
//! password text field in the file. A save that withholds the value (as PdfCraft's does) does not
//! take it out of an earlier revision: an incremental update appends and never removes
//! (7.5.6). [`scan_stored_password_values`] names the field and the revision, never the value.
//!
//! A revision is the file up to one of the ends the caller gives (`Document::revision_ends`). A
//! prefix the caller's opener cannot read is counted in [`PasswordValueScan::unreadable_revisions`]
//! rather than guessed at.
//!
//! Adapted from pdfcer's `crates/pdfcer-password-history/src/lib.rs` at 1b863955 (same author, MIT).

use pdfcraft_cos::{Document, ObjRef, Object};
use pdfcraft_forms::{FieldKind, flags};

/// The most revisions one scan opens; the rest are counted as unreadable.
pub const MAX_REVISIONS: usize = 1024;

/// The most prefix bytes one scan opens in all. Each revision is opened from its own copy, so a
/// file with many revisions costs the sum of its prefixes; past this, revisions are counted as
/// unreadable.
pub const MAX_SCAN_BYTES: usize = 1 << 30;

/// One password field holding a stored `/V` in one revision.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StoredPasswordValue {
    /// The field's fully qualified name in that revision (never its value).
    pub field: String,
    /// Zero-based revision index; the last is the file as a reader opens it.
    pub revision: usize,
}

/// What [`scan_stored_password_values`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PasswordValueScan {
    /// How many revisions the file has (at least 1 when the caller listed any).
    pub revisions: usize,
    /// Revisions not read in full: unopened (unreadable prefix, or past the scan's bounds) or opened with a form read cut short at its depth limit; their
    /// fields are unknown or only partly known.
    pub unreadable_revisions: usize,
    /// Every stored value found, in revision order.
    pub stored: Vec<StoredPasswordValue>,
}

impl PasswordValueScan {
    /// Values in the revision a reader opens. Only a full rewrite that drops them leaves the
    /// file holding none.
    pub fn in_latest(&self) -> impl Iterator<Item = &StoredPasswordValue> {
        let last = self.revisions.saturating_sub(1);
        self.stored.iter().filter(move |s| s.revision == last)
    }

    /// Values in superseded revisions: invisible to a reader, still in the bytes.
    pub fn in_superseded(&self) -> impl Iterator<Item = &StoredPasswordValue> {
        let last = self.revisions.saturating_sub(1);
        self.stored.iter().filter(move |s| s.revision < last)
    }
}

/// List every password text field that stores a `/V`, in every revision.
///
/// `ends` are the revision end offsets, oldest first (`bytes[..ends[i]]` is revision `i`).
/// `open` reads one revision's bytes, with the password the whole file was opened with so an
/// encrypted file's revisions decrypt. The scan is read-only and never returns a value.
pub fn scan_stored_password_values<F>(bytes: &[u8], ends: &[usize], mut open: F) -> PasswordValueScan
where
    F: FnMut(&[u8]) -> Option<Document>,
{
    let mut scan = PasswordValueScan { revisions: ends.len(), ..PasswordValueScan::default() };
    let mut opened = 0usize;
    for (revision, &end) in ends.iter().enumerate() {
        let prefix = bytes.get(..end).filter(|p| revision < MAX_REVISIONS && opened.saturating_add(p.len()) <= MAX_SCAN_BYTES);
        let Some(prefix) = prefix else {
            scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
            continue;
        };
        opened = opened.saturating_add(prefix.len());
        let Some(doc) = open(prefix) else {
            scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
            continue;
        };
        let read = pdfcraft_forms::fields_with_adopted(&doc);
        // A form read cut short has fields this scan never saw: what it found stands, and the
        // revision is disclosed as not fully read.
        if read.truncated {
            scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
        }
        for field in read.items {
            if field.kind == FieldKind::Text
                && field.has(flags::PASSWORD)
                && (field.value.iter().any(|v| !v.is_empty()) || stores_value(&doc, field.obj))
            {
                scan.stored.push(StoredPasswordValue { field: field.name, revision });
            }
        }
    }
    scan
}

/// Whether the field, or the ancestor it inherits `/V` from, stores a non-empty `/V`. The form
/// reader drops a text value of `Off`, which a password field may legitimately hold.
fn stores_value(doc: &Document, field: ObjRef) -> bool {
    let mut at = Some(field);
    for _ in 0..64 {
        let Some(r) = at else { return false };
        let obj = doc.get(r);
        let Some(d) = obj.as_dict() else { return false };
        if let Some(v) = d.get(b"V") {
            return match &*doc.resolve(v) {
                Object::String(s) => !s.bytes.is_empty(),
                Object::Stream(_) => true,
                _ => false,
            };
        }
        at = d.reference(b"Parent");
    }
    false
}
