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

use std::sync::Arc;

use pdfcraft_cos::{DecodeBudget, Document, Object, PdfString};
use pdfcraft_forms::{FieldKind, flags, try_get_ref};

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
    /// Revisions not read in full: unopened (unreadable prefix, or past the scan's bounds), or
    /// opened with a form that could not be read in full (nested past the reader's depth, an
    /// object that would not load) or a stored value that could not be decoded; their fields are
    /// unknown or only partly known.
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
        let mut values = DecodeBudget::new(MAX_VALUE_BYTES, 0);
        // A form read cut short has fields this scan never saw, and a value it could not look at
        // is not one it found absent: what it found stands, and the revision is disclosed as not
        // fully read.
        let mut unread = read.truncated;
        for field in read.items {
            if field.kind != FieldKind::Text || !field.has(flags::PASSWORD) {
                continue;
            }
            // The walk reports a text value of `Off` as no value; the stored `/V` is still there.
            let stored = match stored_value(&doc, field.raw_value.as_ref(), &mut values) {
                Stored::No => field.value.iter().any(|v| !v.is_empty()),
                Stored::Yes => true,
                Stored::Both => {
                    unread = true;
                    true
                }
                Stored::Unreadable => {
                    unread = true;
                    false
                }
            };
            if stored {
                scan.stored.push(StoredPasswordValue { field: field.name, revision });
            }
        }
        if unread {
            scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
        }
    }
    scan
}

/// How much text of stored values one revision's scan decodes in all (the form reader's own limit
/// is the same figure).
const MAX_VALUE_BYTES: usize = 64 << 20;

/// What a field's stored `/V` holds.
enum Stored {
    Yes,
    No,
    /// The value could not be loaded or decoded, so the scan cannot say.
    Unreadable,
    /// An array with a text element and one that could not be read.
    Both,
}

/// Whether the `/V` the form walk gave a field (its own, else its nearest ancestor's) holds text.
/// A string that decodes to nothing (`<FEFF>`) and an empty stream hold none; a text of `Off`
/// is a value, and so is any name. An array is read element by element.
fn stored_value(doc: &Document, raw: Option<&Object>, budget: &mut DecodeBudget) -> Stored {
    let Some(raw) = raw else { return Stored::No };
    let first = one_value(doc, raw, budget);
    let Object::Array(items) = &*follow(doc, raw).unwrap_or_else(|| Arc::new(Object::Null)) else {
        return first;
    };
    // Elements past the cap are not read: say so rather than call the field empty.
    let mut unread = items.len() > MAX_ELEMENTS;
    let mut text = false;
    for item in items.iter().take(MAX_ELEMENTS) {
        match one_value(doc, item, budget) {
            Stored::Yes => text = true,
            Stored::Unreadable | Stored::Both => unread = true,
            Stored::No => {}
        }
    }
    match (text, unread) {
        (true, true) => Stored::Both,
        (true, false) => Stored::Yes,
        (false, true) => Stored::Unreadable,
        (false, false) => Stored::No,
    }
}

/// How many elements of an array `/V` are read.
const MAX_ELEMENTS: usize = 64;

/// `obj` with its references followed a few steps; `None` when one would not load or the chain is
/// longer than that.
fn follow(doc: &Document, obj: &Object) -> Option<Arc<Object>> {
    let mut obj = Arc::new(obj.clone());
    for _ in 0..8 {
        let Object::Ref(r) = &*obj else { return Some(obj) };
        obj = try_get_ref(doc, *r).ok()?;
    }
    if matches!(&*obj, Object::Ref(_)) { None } else { Some(obj) }
}

fn one_value(doc: &Document, raw: &Object, budget: &mut DecodeBudget) -> Stored {
    let Some(obj) = follow(doc, raw) else { return Stored::Unreadable };
    match &*obj {
        Object::String(s) => holds(!s.to_text().is_empty()),
        Object::Name(n) => holds(!n.is_empty()),
        Object::Stream(s) => match budget.decode_strict(doc, s) {
            Ok(bytes) => holds(!PdfString::literal(bytes).to_text().is_empty()),
            Err(_) => Stored::Unreadable,
        },
        _ => Stored::No,
    }
}

fn holds(text: bool) -> Stored {
    if text { Stored::Yes } else { Stored::No }
}
