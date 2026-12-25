//! Page filters: even or odd page numbers, and orientation as displayed.

/// Page filters of Acrobat's Rotate Pages and page selection: even/odd page numbers and
/// orientation (as displayed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PageParity {
    #[default]
    Both,
    Even,
    Odd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PageOrientation {
    #[default]
    Both,
    Landscape,
    Portrait,
}

/// The pages of `pages` (0-based) that pass the filters.
pub fn filter_pages(info: &pdfcraft_render::DocInfo, pages: &[usize], parity: PageParity, orientation: PageOrientation) -> Vec<usize> {
    pages
        .iter()
        .copied()
        .filter(|p| match parity {
            PageParity::Both => true,
            // Page numbers are 1-based: index 1 is page 2, an even page.
            PageParity::Even => p % 2 == 1,
            PageParity::Odd => p % 2 == 0,
        })
        .filter(|p| {
            let Some(pg) = info.pages.get(*p) else { return false };
            match orientation {
                PageOrientation::Both => true,
                PageOrientation::Landscape => pg.width > pg.height,
                PageOrientation::Portrait => pg.width <= pg.height,
            }
        })
        .collect()
}

/// Resolve a typed extraction range into physical pages in the order entered, each once.
pub fn extract_page_range(count: usize, range: &str, subset: crate::print::Subset) -> Result<Vec<usize>, crate::print::PrintError> {
    use crate::print::{PrintError, select_pages};

    if range.trim().is_empty() {
        return Err(PrintError::NoPages);
    }
    if range.len() > 16_384 {
        return Err(PrintError::Invalid("Page range exceeds 16384 bytes".into()));
    }
    let mut pages = select_pages(count, Some(range), &[], subset, false)?;
    let mut seen = std::collections::HashSet::new();
    pages.retain(|page| seen.insert(*page));
    Ok(pages)
}
