//! Header and footer application across several files: shared limits, validation, and session
//! helper used by the app's Header and footer ▸ Add to files… dialog and `doc_header_footer_multi`.

use crate::{DocId, Edit, EditError, HeaderFooter, Session};

/// The most files one run marks.
pub const HEADER_FOOTER_MAX_FILES: usize = 1000;
/// The most bytes of files one run reads or stages.
pub const HEADER_FOOTER_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// Why a multi-file header and footer run cannot start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HeaderFooterBatchError {
    #[error("enter text in at least one header or footer box")]
    EmptyText,
    #[error("header and footer text contains an unsupported character ({0:?})")]
    Undrawable(char),
    #[error("there are no files to mark, or more than 1000")]
    Count,
}

/// Refuses a batch whose file count or header/footer settings cannot be applied.
pub fn check_header_footer_batch(settings: &HeaderFooter, file_count: usize) -> Result<(), HeaderFooterBatchError> {
    if file_count == 0 || file_count > HEADER_FOOTER_MAX_FILES {
        return Err(HeaderFooterBatchError::Count);
    }
    if !settings.text.iter().any(|box_text| !box_text.trim().is_empty()) {
        return Err(HeaderFooterBatchError::EmptyText);
    }
    if let Some(ch) = settings.first_undrawable() {
        return Err(HeaderFooterBatchError::Undrawable(ch));
    }
    Ok(())
}

impl Session {
    /// Adds `settings` to `pages` (0-based) of document `id`, replacing existing headers and
    /// footers on those pages when `replace` is true.
    pub fn add_header_footer(&mut self, id: DocId, pages: Vec<usize>, settings: HeaderFooter, replace: bool) -> Result<(), EditError> {
        self.apply(id, Edit::AddHeaderFooter { pages, settings, replace })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{HEADER_FOOTER_MAX_FILES, HeaderFooterBatchError, check_header_footer_batch};
    use crate::HeaderFooter;

    fn footer(text: &str) -> HeaderFooter {
        let mut hf = HeaderFooter::default();
        hf.text[4] = text.into();
        hf
    }

    #[test]
    fn empty_or_too_many_files_is_refused() {
        assert_eq!(check_header_footer_batch(&footer("Contact us"), 0), Err(HeaderFooterBatchError::Count));
        assert_eq!(check_header_footer_batch(&footer("Contact us"), HEADER_FOOTER_MAX_FILES + 1), Err(HeaderFooterBatchError::Count));
        assert!(check_header_footer_batch(&footer("Contact us"), HEADER_FOOTER_MAX_FILES).is_ok());
    }

    #[test]
    fn blank_or_undrawable_header_footer_is_refused() {
        assert_eq!(check_header_footer_batch(&footer("   "), 1), Err(HeaderFooterBatchError::EmptyText));
        assert_eq!(check_header_footer_batch(&footer("Привет"), 1), Err(HeaderFooterBatchError::Undrawable('П')));
    }
}
