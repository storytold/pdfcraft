//! The errors editing and combining report.

use crate::measure;

/// Why a file can't be a source for Combine Files (or Insert / Replace pages).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SourceProblem {
    #[error("it is password-protected")]
    Password,
    #[error("the password is wrong")]
    WrongPassword,
    #[error("its security settings don't allow copying pages")]
    NotPermitted,
    #[error("{0}")]
    Unreadable(String),
}

/// Which tool made a copy that [`EditError::UnusableCopy`] refuses, to name it in the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CopyOf {
    /// Optimize PDF (the PDF Optimizer, `doc_optimize`, a batch optimize step).
    #[error("optimized copy")]
    Optimize,
    /// Reduce File Size.
    #[error("reduced copy")]
    Reduce,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum EditError {
    #[error("no such document")]
    NoDocument,
    #[error("this document can't be edited: {0}")]
    ReadOnly(String),
    #[error("the document's security settings don't allow {0}; open it with the owner password to make this change")]
    NotPermitted(&'static str),
    /// A certification named by the catalog's `/Perms /DocMDP` doesn't permit the change (ISO
    /// 32000-2 §12.8.2.2.1, Table 257): `level` is its DocMDP `/P`, `what` the kind of change.
    #[error("{}", certified_message(*level, what))]
    Certified { level: u8, what: &'static str },
    #[error("{0}")]
    Organize(#[from] pdfcraft_organize::OrganizeError),
    #[error("{0}")]
    Bookmark(#[from] pdfcraft_organize::OutlineError),
    #[error("{0}")]
    Comment(#[from] pdfcraft_annot::AnnotError),
    #[error(transparent)]
    Measure(#[from] measure::MeasureError),
    #[error("{0}")]
    Protection(String),
    #[error("the password is incorrect")]
    WrongPassword,
    #[error("{0}")]
    Form(#[from] pdfcraft_forms::FormError),
    #[error(transparent)]
    Redact(#[from] pdfcraft_redact::RedactError),
    #[error("{0}")]
    Region(#[from] pdfcraft_region::RegionError),
    #[error("{0}")]
    Print(String),
    #[error("{0}")]
    Accessibility(String),
    #[error(transparent)]
    Data(#[from] pdfcraft_xfdf::DataError),
    #[error("{0}")]
    Edit(#[from] pdfcraft_edit::EditError),
    #[error("{0}")]
    Create(#[from] pdfcraft_create::CreateError),
    #[error("the edited document could not be written: {0}")]
    Write(String),
    #[error("the edited document could not be reopened: {0}")]
    Reopen(String),
    #[error("couldn't use {0}")]
    Source(String),
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("nothing to redo")]
    NothingToRedo,
    #[error("{0}")]
    Sign(String),
    #[error("{0}")]
    Optimize(String),
    /// A copy that Optimize PDF or Reduce File Size made would not open again, so it was not
    /// written.
    #[error("the {0} could not be reopened, so nothing was written: {1}")]
    UnusableCopy(CopyOf, String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0} isn't possible in a signed document: it would rewrite the file and invalidate the signatures")]
    SignedRewrite(String),
    #[error("this document is signed: rewriting it would invalidate its signatures (save it incrementally instead)")]
    Signed,
    #[error("{0}")]
    Invalid(String),
}

/// The sentence for [`EditError::Certified`]: what the certification allows, and that `what`
/// isn't among it.
fn certified_message(level: u8, what: &str) -> String {
    // The document information (`/Info`) is metadata, which every level leaves open.
    let allows = match level {
        1 => "no changes allowed but to its document information",
        2 => "only filling in forms, page templates, signing and document information allowed",
        _ => "only filling in forms, page templates, signing, comments and document information allowed",
    };
    format!("the document is certified with {allows}: {what} would invalidate the certification, so the document was not changed")
}

impl From<pdfcraft_sign::SignError> for EditError {
    fn from(e: pdfcraft_sign::SignError) -> Self {
        EditError::Sign(e.to_string())
    }
}

impl EditError {
    /// A field's validate action refused the value it was given (ISO 32000-2 Table 199 `/V`).
    /// The document is unchanged and the field keeps its value; an interface drops the typing
    /// rather than holding the user in the field.
    pub fn is_rejected_value(&self) -> bool {
        matches!(self, EditError::Form(pdfcraft_forms::FormError::Rejected(_)))
    }
}
