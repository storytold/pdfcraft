//! The crate's integration tests, linked into one test binary.

mod support {
    pub mod font_fixture;
}

mod dingbat_check_box;
mod document_fonts;
mod form_edit_reads;
mod form_rotation;
mod insert_attachments;
mod marked_content_isolation;
mod ocr_edit;
mod office_export_images;
mod optimize_unembed_fonts;
mod page_templates;
mod pdfa4_metadata;
mod pdfa_gate;
mod private_image_resize;
mod private_text_glyphs;
mod rename_name_length;
mod xfa_repeat;
