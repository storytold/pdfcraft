//! pdfcraft-edit — page content editing (L4). Today: page marks, Acrobat's Header & footer,
//! Watermark, Background and Bates numbering (execution plan M7.6).
//!
//! **Atomic page-mark operations.** Adding or replacing headers/footers, watermarks and backgrounds
//! stages the whole call on a document snapshot and commits only after every selected page succeeds.
//! An error preserves existing marks, content, resources, pending edits and allocated objects. The
//! snapshot shares original PDF bytes and unchanged objects; it copies the overlay table and metadata.
//!
//! **How marks are stored.** Each mark is one content stream appended to (or, for content behind
//! the page, inserted after the backgrounds at the start of) the page's `/Contents`, drawn in
//! display space (after `/Rotate`) and wrapped in a marked-content artifact (§14.8.2.2) so
//! readers and screen readers skip it:
//! `/Artifact <</Type /Pagination /Subtype /Header /PCMark /HeaderFooter>> BDC … EMC`. The
//! `/PCMark` entry (also in the stream dictionary) names the kind of mark, which is how Update and
//! Remove find them again without decompressing page content. A header and footer that draws
//! Bates numbers also has `/PCBates true` in its stream dictionary, so Remove Bates numbering
//! takes it off and leaves the other headers and footers. When
//! anything is drawn on top, the page's original content is wrapped in `q … Q` (two tiny streams)
//! so its graphics state cannot reach the mark. The closing stream also ends known unfinished
//! marked-content sequences before the new mark.
//!
//! Text uses standard Helvetica (WinAnsi) added to the page resources as `/PCHelv`; headers and
//! footers may use standard Times (`/PCTimes`) or Courier (`/PCCour`) instead (#3754). Printer
//! marks take another name when the page already uses `/PCHelv` for a font of its own.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};
use pdfcraft_fonts::helvetica_width;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum EditError {
    /// Holds the 0-based index; the message names the 1-based page a user counts (#1550).
    #[error("page {} does not exist", .0.saturating_add(1))]
    NoSuchPage(usize),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Cos(#[from] pdfcraft_cos::CosError),
}

pub type Rgb = [f64; 3];

pub mod backdrop;
pub use backdrop::{Backdrop, backdrops_left_off, page_backdrop, page_backdrops, replace_backdrops};
pub use text::strip_subset_tag;
mod background;
pub use background::page_background;
mod rules;
pub use rules::page_rules;
pub mod objects;
pub use objects::{
    CopiedObjects, EditableObject, MAX_MOVE_OBJECTS, ObjectInventory, ObjectKind, ObjectTarget, PastedGraphicsLoss, copy_objects,
    copy_objects_with_layers, editable_objects, editable_objects_with_layers, move_objects, move_objects_with_layers, object_inventory,
    object_inventory_with_layers, paste_objects, paste_objects_with_layers, pasted_graphics_loss, pasted_graphics_loss_objects, pasted_graphics_lost,
    pasted_graphics_placement_loss,
};
mod restack;
pub use restack::{
    Restack, added_is_topmost, restack_object, restack_objects, restack_objects_mapped, restack_objects_mapped_with_layers,
    restack_objects_with_layers, restack_refused_one_level,
};

mod flatten;
pub use flatten::{flatten, flatten_fill_sign, is_reply};
pub mod graphics;
mod image_opacity;
pub use graphics::{
    GraphicPaints, MAX_PAGE_GRAPHICS, PageGraphic, delete_graphic, delete_graphic_with_layers, delete_graphics, delete_graphics_with_layers,
    graphic_paints_in_rect, graphic_paints_in_rect_with_layers, page_graphics, page_graphics_with_layers, resize_graphic, resize_graphic_with_layers,
};
pub mod images;
pub use image_opacity::image_opacities;
mod ungroup;
pub use images::{
    ArrangeOrder, ImageChange, PageImage, added_image_indexes, added_index_for_image, change_image, page_images, reading_images, rect_to_rect,
    turn_about_centre, turn_by_degrees,
};
pub mod bidi;
pub mod indic;
mod linebreak;
pub mod paragraph_align;
pub mod text;
pub use text::{
    BlockKey, BlockStyle, LineEdit, MAX_FORM_DEPTH, MAX_FORM_VISITS, RangeStyle, ReadingBlocks, RunSources, TextBlock, TextLine, TextSession,
    block_overlapping, clear_block, glyph_text_lines, glyph_text_lines_with_blank_clips, reading_blocks, reading_blocks_checked, replace_block,
    replace_line, rewrite_block, text_blocks, text_lines,
};
pub mod printer_marks;
pub use printer_marks::{PrinterMarks, add_printer_marks};
mod colour;
pub mod convert_colours;
pub mod hairlines;
mod page_streams;
pub use convert_colours::{ColourTarget, ConvertColours, Converted as ColoursConverted, ImageRecolour, convert_colours};
pub mod spots_to_process;
pub use hairlines::{Fixed as HairlinesFixed, Hairlines, fix_hairlines};
pub mod rename_ink;
pub use rename_ink::{InkRenamed, MAX_INK_NAME, ink_name_bytes, ink_rename_refusal, rename_ink};
pub use spots_to_process::{SpotRefusal, SpotsConverted, convert_spots_to_process, spot_selection_refusal};
pub mod added;
pub use added::{
    Added, AddedImage, AddedText, Align, Content, Family, Ink, MarkerScan, add_content, delete_content, first_undrawable, isolate_content,
    list_added, scan_markers, update_content,
};

mod apply;
mod marks;
mod place;

pub use apply::{
    add_background, add_header_footer, add_watermark, header_footers, marks_present, newest_header_footer, over_header_footer, remove_bates,
    remove_header_footer, remove_marks, under_header_footer, unrecorded_header_footer_pages, update_header_footer,
};
#[cfg(test)]
use marks::bates_start;
pub use marks::{Background, Context, HeaderFooter, HeaderFooterMark, MarkKind, MarkSource, Watermark, expand, recorded_header_footer};
use marks::{matrix_number, n};
pub(crate) use place::undrawable;
#[cfg(test)]
use place::{ISOLATION_MAX_DEPTH, OLD_WRAP_CLOSE, WRAP_CLOSE, WRAP_OPEN, is_wrap_close, page_fonts, stream_bytes, stream_tag, tagged, wrapper_role};
use place::{Reach, check, check_on_top, contents, draw_on_top, lift_on_top, page_list, place_tagged, revealed_under_paint};
pub use place::{add_type3_fonts, stamp, stamp_redaction, stamp_with_fonts, undrawable_message};

#[cfg(test)]
mod find_replace_rows_tests;
#[cfg(test)]
mod marked_isolation_tests;
#[cfg(test)]
mod paragraph_spacing_break_tests;
#[cfg(test)]
mod paragraph_spacing_tests;
#[cfg(test)]
mod raised_row_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_rise_tests;
