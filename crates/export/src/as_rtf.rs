//! Rich Text Format through craft-rtf's full writer (storytold/craft-libs#793): the pages are
//! mapped onto a `craft_wordmodel::Document` ([`super::as_word`]), every page flowing.

use super::as_word::{FontDescriptor, Meta, Plan, flow_doc};
use super::layout::Page;

/// The body text's font, as PdfCraft's RTF has always named it (a reader without Helvetica draws
/// it in its sans-serif, which the font table's `\fswiss` asks for).
const FONT: &str = "Helvetica";

/// The application the RTF names as its writer (`{\*\generator}`).
pub(crate) const GENERATOR: &str = "PdfCraft";

/// Rich Text Format: paragraphs with their sizes, bold, italic and colours, headings, tables,
/// pictures, and each page in a section of its own size.
pub fn rtf(pages: &[Page]) -> String {
    rtf_with_title(pages, "")
}

/// [`rtf`] with the document's title (`\info\title`).
pub fn rtf_with_title(pages: &[Page], title: &str) -> String {
    rtf_with_title_checked(pages, title).0
}

/// [`rtf_with_title`], and the pages (0-based) that lost a picture: one past the RTF's limits on
/// its pictures, or one it couldn't prepare. Those pages keep their other content.
pub fn rtf_with_title_checked(pages: &[Page], title: &str) -> (String, Vec<usize>) {
    rtf_with_fonts(pages, title, &[])
}

/// [`rtf_with_title_checked`], with what the `descriptors` of the PDF's fonts say of their faces.
/// The RTF embeds no fonts: the text set in a font Word lacks is written in the substitute the
/// Word export chooses for it ([`super::docx_with_fonts`]), the one its lines are measured in,
/// and the font table gives each font the family and pitch its descriptor gives (else its name).
pub fn rtf_with_fonts(pages: &[Page], title: &str, descriptors: &[FontDescriptor]) -> (String, Vec<usize>) {
    let plan = Plan::new(pages, &[], descriptors);
    let renamed = plan.rename(pages);
    let pages = renamed.as_deref().unwrap_or(pages);
    let (doc, omitted) = flow_doc(pages, &Meta { title, language: None, font: FONT, embedded: &[] });
    (plan.rtf_font_table(&doc, craft_rtf::doc::export_with_generator(&doc, GENERATOR)), omitted)
}
