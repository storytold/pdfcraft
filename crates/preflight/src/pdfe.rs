//! Read-only verification of an explicitly scoped subset of PDF/E-1.

use pdfcraft_cos::{Document, ObjRef};

/// A stable identifier for a PDF/E-1 verification rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckId {
    /// ISO 24517-1 clause 6.1: the file header starts at byte offset zero.
    HeaderOffset,
    /// ISO 24517-1 clause 6.2: the trailer has two non-empty file identifier strings.
    TrailerId,
    /// ISO 24517-1 clause 6.7: streams do not refer to external files.
    ExternalStream,
}

impl CheckId {
    /// Every implemented check, in report order.
    pub const ALL: [Self; 3] = [Self::HeaderOffset, Self::TrailerId, Self::ExternalStream];

    /// Maps this check to its stable diagnostic identifier.
    ///
    /// # Returns
    ///
    /// `"PDFE1-6.1"` for [`CheckId::HeaderOffset`], `"PDFE1-6.2"` for
    /// [`CheckId::TrailerId`] and `"PDFE1-6.7-External"` for [`CheckId::ExternalStream`].
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::HeaderOffset => "PDFE1-6.1",
            Self::TrailerId => "PDFE1-6.2",
            Self::ExternalStream => "PDFE1-6.7-External",
        }
    }

    /// Maps this check to the ISO 24517-1 clause it implements.
    ///
    /// # Returns
    ///
    /// `"6.1"` for [`CheckId::HeaderOffset`], `"6.2"` for [`CheckId::TrailerId`] and `"6.7"` for
    /// [`CheckId::ExternalStream`].
    #[must_use]
    pub fn clause(self) -> &'static str {
        match self {
            Self::HeaderOffset => "6.1",
            Self::TrailerId => "6.2",
            Self::ExternalStream => "6.7",
        }
    }
}

/// The outcome of one verification rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The document satisfies the rule.
    Passed,
    /// The document violates the rule.
    Failed,
    /// The rule could not be evaluated from the available document data.
    Unavailable,
}

impl Status {
    /// Maps this status to its stable lowercase representation.
    ///
    /// # Returns
    ///
    /// `"passed"`, `"failed"` or `"unavailable"`, according to the variant.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Unavailable => "unavailable",
        }
    }
}

/// The status reported for one implemented verification rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// The rule that was evaluated.
    pub id: CheckId,
    /// The outcome of evaluating the rule.
    pub status: Status,
}

/// A specific violation found while evaluating a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The rule that the document violates.
    pub check: CheckId,
    /// A human-readable description of the violation.
    pub message: &'static str,
    /// The indirect object containing the violation, when one can be identified.
    pub object: Option<ObjRef>,
}

/// The results of the implemented PDF/E-1 checks.
///
/// This report is explicitly partial: an empty [`Report::violations`] list does not establish
/// overall PDF/E-1 conformance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The profile whose rules were evaluated.
    pub profile: &'static str,
    /// The scope of the report; `partial` means only the listed checks were evaluated.
    pub coverage: &'static str,
    /// One result for every entry in [`CheckId::ALL`], in the same order.
    pub checks: Vec<Check>,
    /// All violations found, sorted by check, object and message.
    pub violations: Vec<Violation>,
}

/// Evaluates the implemented PDF/E-1 checks without modifying the document.
///
/// The returned report covers only [`CheckId::ALL`]; passing those checks does not establish
/// overall PDF/E-1 conformance.
///
/// # Arguments
///
/// * `doc` - The parsed document to inspect read-only.
///
/// # Returns
///
/// A partial report containing one status per implemented check and every violation found.
#[must_use]
pub fn verify(doc: &Document) -> Report {
    let mut violations = Vec::new();
    if doc.header_offset() != 0 || !doc.bytes().starts_with(b"%PDF-") {
        violations.push(Violation {
            check: CheckId::HeaderOffset,
            message: "The % character of the file header is not at byte offset 0",
            object: None,
        });
    }
    match crate::trailer::check(doc) {
        Some(crate::trailer::IdProblem::Missing) => {
            violations.push(Violation { check: CheckId::TrailerId, message: "The trailer has no file identifier (ID)", object: None });
        }
        Some(crate::trailer::IdProblem::Malformed) => violations.push(Violation {
            check: CheckId::TrailerId,
            message: "The trailer file identifier (ID) is not an array of two non-empty strings",
            object: None,
        }),
        None => {}
    }
    if !doc.reconstructed() {
        for (object_ref, object) in crate::objects(doc) {
            let pdfcraft_cos::Object::Stream(stream) = &*object else { continue };
            for (key, message) in [
                (b"F".as_slice(), "The stream dictionary contains the external-file key F"),
                (b"FFilter".as_slice(), "The stream dictionary contains the external-file key FFilter"),
                (b"FDecodeParams".as_slice(), "The stream dictionary contains the external-file key FDecodeParams"),
                (b"FDecodeParms".as_slice(), "The stream dictionary contains the external-file key FDecodeParms"),
            ] {
                if stream.dict.get(key).is_some() {
                    violations.push(Violation { check: CheckId::ExternalStream, message, object: Some(object_ref) });
                }
            }
        }
    }
    let streams_unavailable = doc.reconstructed() || !doc.unreadable_objects().is_empty();
    finish(violations, streams_unavailable)
}

fn finish(mut violations: Vec<Violation>, streams_unavailable: bool) -> Report {
    violations.sort_by_key(|v| (v.check, v.object, v.message));
    let checks = CheckId::ALL
        .into_iter()
        .map(|id| {
            let failed = violations.iter().any(|v| v.check == id);
            let unavailable = id == CheckId::ExternalStream && streams_unavailable;
            Check {
                id,
                status: if unavailable {
                    Status::Unavailable
                } else if failed {
                    Status::Failed
                } else {
                    Status::Passed
                },
            }
        })
        .collect();
    Report { profile: "PDF/E-1", coverage: "partial", checks, violations }
}
