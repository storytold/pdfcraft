//! The crate's integration tests, linked into one test binary.

mod support {
    pub mod certificate;
    pub mod font_fixture;
}

mod certificate_actions;
mod certificate_display;
mod certificate_permissions;
mod certificate_scoped_refresh;
mod certificate_working_file;
mod dingbat_check_box;
mod document_fonts;
mod form_edit_reads;
mod form_rotation;
mod insert_attachments;
mod marked_content_isolation;
mod ocr_edit;
mod office_export_images;
mod page_templates;
mod private_image_resize;
mod private_text_glyphs;
mod rename_name_length;
mod xfa_repeat;
