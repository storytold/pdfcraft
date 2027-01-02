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

/// Why [`crate::Session::check_header_footer`] refused a printed header or footer: a line too
/// wide for its page, or above or below it, each told apart so a caller can show it beside the
/// lines, or any other reason.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RunningRefusal {
    #[error("{0}")]
    TooWide(String),
    #[error("{0}")]
    OffPage(String),
    #[error(transparent)]
    Other(#[from] EditError),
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
    /// A header or footer with text was asked for on a print of a selected area: the line would
    /// be stamped outside the area, then clipped or left out.
    #[error("area prints part of a page, without a header or footer: leave out one or the other")]
    RunningWithArea,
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
