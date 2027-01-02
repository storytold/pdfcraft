//! Which free text annotations are callouts (ISO 32000-2 §12.5.6.6), read by one rule.
//!
//! The drawing, the comment summaries, the inspector and the comment edits all decide whether a
//! free text annotation has a leader line; they go through [`is_callout`] so a comment shows
//! arrow-point and knee handles, line endings and a leader line that moves with its box only when
//! that line is drawn.

/// Whether an annotation with subtype `subtype` and intent `intent` (`/IT`, read through any
/// reference), which carries a callout line (`/CL`) when `has_callout_line`, is a callout: ISO
/// 32000-2 Table 177 makes `/CL` "meaningful only if IT is FreeTextCallout", so a text box or
/// typewriter text that carries one has no leader line.
pub fn is_callout(subtype: Option<&[u8]>, intent: Option<&[u8]>, has_callout_line: bool) -> bool {
    subtype == Some(b"FreeText".as_slice()) && intent == Some(b"FreeTextCallout".as_slice()) && has_callout_line
}
