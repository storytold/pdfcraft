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
use pdfcraft_forms::{Field, FieldKind, flags, try_get_ref};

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
    /// Zero-based revisions whose XFA datasets hold a password value, or whose form could not be
    /// checked for one (the XFA reader does not name the fields).
    pub xfa_revisions: Vec<usize>,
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
///
/// Revisions are opened newest first. One that does not fit in what is left of the bounds, the
/// newest included when it alone is over [`MAX_SCAN_BYTES`], is skipped and counts as unreadable.
pub fn scan_stored_password_values<F>(bytes: &[u8], ends: &[usize], mut open: F) -> PasswordValueScan
where
    F: FnMut(&[u8]) -> Option<Document>,
{
    let mut scan = PasswordValueScan { revisions: ends.len(), ..PasswordValueScan::default() };
    let (mut opened, mut opened_bytes) = (0usize, 0usize);
    for (revision, &end) in ends.iter().enumerate().rev() {
        let prefix = bytes.get(..end).filter(|p| opened < MAX_REVISIONS && opened_bytes.saturating_add(p.len()) <= MAX_SCAN_BYTES);
        let Some(prefix) = prefix else {
            scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
            continue;
        };
        opened += 1;
        opened_bytes = opened_bytes.saturating_add(prefix.len());
        let Some(doc) = open(prefix) else {
            scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
            continue;
        };
        scan_revision(&doc, revision, &mut scan);
    }
    scan.stored.sort_by_key(|s| s.revision);
    scan.xfa_revisions.sort_unstable();
    scan
}

/// Read one opened revision into `scan`.
fn scan_revision(doc: &Document, revision: usize, scan: &mut PasswordValueScan) {
    let read = pdfcraft_forms::fields_with_adopted(doc);
    let mut values = DecodeBudget::new(MAX_VALUE_BYTES, 0);
    // A form read cut short has fields this scan never saw, and a value it could not look at
    // is not one it found absent: what it found stands, and the revision is disclosed as not
    // fully read.
    let mut unread = read.truncated;
    for field in read.items {
        if field.kind != FieldKind::Text || !field.has(flags::PASSWORD) {
            continue;
        }
        let (stored, unseen) = field_stored(doc, &field, &mut values);
        unread |= unseen;
        if stored {
            scan.stored.push(StoredPasswordValue { field: field.name, revision });
        }
    }
    if pdfcraft_xfa::has_password_values(doc) {
        scan.xfa_revisions.push(revision);
    }
    if unread {
        scan.unreadable_revisions = scan.unreadable_revisions.saturating_add(1);
    }
}

/// How many separate widgets of one field have their own `/V` read.
const MAX_WIDGETS: usize = 1024;

/// Whether a password field stores a value, and whether some of what it might store could not be
/// read: its own `/V` (unless that is the default its author wrote, which a save restores), or the
/// `/V` of one of its separate widgets.
pub(crate) fn field_stored(doc: &Document, field: &Field, budget: &mut DecodeBudget) -> (bool, bool) {
    let typed = field.value.iter().any(|v| !v.is_empty());
    let (mut text, mut unread) = match stored_value(doc, field.raw_value.as_ref(), budget) {
        // The walk reports a text value of `Off` as no value; the stored `/V` is still there.
        Stored::No => (typed, false),
        other => tally(&other),
    };
    // `value` leaves out array elements that are not strings or names, so it is compared only when
    // it holds every element of the stored `/V`.
    let whole = field.raw_value.as_ref().is_none_or(|v| doc.resolve(v).as_array().is_none_or(|a| a.len() == field.value.len()));
    if typed && whole && field.value == field.default {
        text = false;
    }
    for (n, widget) in field.widgets.iter().filter(|w| w.obj != field.obj).enumerate() {
        if n == MAX_WIDGETS {
            unread = true;
            break;
        }
        let Ok(held) = try_get_ref(doc, widget.obj) else {
            unread = true;
            continue;
        };
        let Some(v) = held.as_dict().and_then(|d| d.get(b"V")) else { continue };
        let (t, u) = tally(&stored_value(doc, Some(v), budget));
        text |= t;
        unread |= u;
    }
    (text, unread)
}

/// `(holds text, could not be read in full)` for a classified value.
fn tally(s: &Stored) -> (bool, bool) {
    match s {
        Stored::Yes => (true, false),
        Stored::No => (false, false),
        Stored::Unreadable => (false, true),
        Stored::Both => (true, true),
    }
}

/// The revision ends to scan, and whether the file's earlier revisions could not be listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionPlan {
    /// Oldest first; the last is the file as a reader opens it.
    pub ends: Vec<usize>,
    /// The reader rebuilt the file's index, so its earlier revisions are not listed and not scanned.
    pub history_unlisted: bool,
}

/// The ends to scan for a file whose reader listed `listed` (`Document::revision_ends`) and says
/// whether it rebuilt the index (`Document::reconstructed`), which leaves its history unlisted. A
/// file with an empty list is scanned as one revision. An update the list leaves out because it has
/// no `%%EOF` (a `startxref` follows the last listed end) is scanned too, as the last revision: it
/// is what a reader opens. Other trailing bytes that spell `startxref` count the same way.
pub fn plan_revisions(bytes: &[u8], listed: Vec<usize>, reconstructed: bool) -> RevisionPlan {
    let mut ends = listed;
    match ends.last().copied() {
        None => ends.push(bytes.len()),
        Some(last) => {
            if bytes.get(last..).is_some_and(|tail| tail.windows(STARTXREF.len()).any(|w| w == STARTXREF)) {
                ends.push(bytes.len());
            }
        }
    }
    RevisionPlan { ends, history_unlisted: reconstructed }
}

const STARTXREF: &[u8] = b"startxref";

impl PasswordValueScan {
    /// Record that earlier revisions could not be listed: at least one revision was not read.
    pub fn note_unlisted_history(&mut self) {
        self.unreadable_revisions = self.unreadable_revisions.max(1);
    }

    /// Whether the revision a reader opens has XFA data holding a password.
    pub fn xfa_in_latest(&self) -> bool {
        self.revisions.checked_sub(1).is_some_and(|last| self.xfa_revisions.contains(&last))
    }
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
