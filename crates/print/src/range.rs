//! Select print pages in document order or in the order entered in the print dialog.

use crate::PrintError;
use craft_pages::print_range::{self, PrintRangeError};
pub use craft_pages::print_range::{MAX_SELECTED, position};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Subset {
    #[default]
    All,
    Odd,
    Even,
}

impl From<Subset> for craft_pages::Subset {
    fn from(value: Subset) -> Self {
        match value {
            Subset::All => Self::All,
            Subset::Odd => Self::Odd,
            Subset::Even => Self::Even,
        }
    }
}

impl From<PrintRangeError> for PrintError {
    fn from(value: PrintRangeError) -> Self {
        match value {
            PrintRangeError::NoPages => Self::NoPages,
            PrintRangeError::OutOfRange(page, count) => Self::OutOfRange(page, count),
            PrintRangeError::NotAPage(token) => Self::NotAPage(token),
            PrintRangeError::TooManySelected(limit) => Self::TooManySelected(limit),
        }
    }
}

/// Resolve logical labels and typed page ranges into zero-based page positions in print order.
pub fn select_pages(count: usize, range: Option<&str>, labels: &[String], subset: Subset, reverse: bool) -> Result<Vec<usize>, PrintError> {
    print_range::select_pages(count, range, labels, subset.into(), reverse).map_err(PrintError::from)
}

/// Apply the subset and reverse options to positions selected in the document.
pub fn select_listed(count: usize, pages: &[usize], subset: Subset, reverse: bool) -> Result<Vec<usize>, PrintError> {
    print_range::select_listed(count, pages, subset.into(), reverse).map_err(PrintError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_ended_range_of_empty_document_is_an_error() {
        assert!(select_pages(0, Some("-"), &[], Subset::All, false).is_err());
    }

    #[test]
    fn plus_sign_is_not_a_page() {
        for r in ["+3", "+2-4", "2-+4"] {
            assert!(matches!(select_pages(5, Some(r), &[], Subset::All, false), Err(PrintError::NotAPage(_))), "accepted {r}");
        }
    }

    #[test]
    fn open_ended_range_covers_all_pages() {
        assert_eq!(select_pages(5, Some("-"), &[], Subset::All, false).unwrap(), vec![0, 1, 2, 3, 4]);
    }

    /// Repeating a range is allowed up to the limit, and refused past it before the pages are
    /// listed: 1,000 pages selected 100 times is the limit, once more is not.
    #[test]
    fn a_range_selects_at_most_the_limit() {
        let whole = vec!["1-"; MAX_SELECTED / 1000].join(",");
        assert_eq!(select_pages(1000, Some(&whole), &[], Subset::All, false).unwrap().len(), MAX_SELECTED);
        let e = select_pages(1000, Some(&format!("{whole},1")), &[], Subset::All, false).unwrap_err();
        assert!(e.to_string().contains("more than 100000 pages"), "{e}");
        // A document longer than the limit can still be printed whole, once.
        assert_eq!(select_pages(MAX_SELECTED + 1, Some("1-"), &[], Subset::All, false).unwrap().len(), MAX_SELECTED + 1);
    }

    /// Labels resolve through one index: the first page with a label wins, and a hyphenated
    /// label works as an endpoint, among many labels and many dashes.
    #[test]
    fn labels_resolve_through_the_index() {
        let labels: Vec<String> = (0..50_000).map(|i| format!("A-{i}")).collect();
        assert_eq!(select_pages(labels.len(), Some("A-3-A-5"), &labels, Subset::All, false).unwrap(), vec![3, 4, 5]);
        let dashes = "-".repeat(10_000);
        assert!(select_pages(labels.len(), Some(&dashes), &labels, Subset::All, false).is_err());
        // a token with no label as long as any of its halves costs no hashing of them
        let long_token = format!("{}A-3", "-".repeat(200_000));
        assert!(select_pages(labels.len(), Some(&long_token), &labels, Subset::All, false).is_err());
        let twice = vec!["x".to_string(), "x".to_string()];
        assert_eq!(select_pages(2, Some("x"), &twice, Subset::All, false).unwrap(), vec![0]);
    }
}
