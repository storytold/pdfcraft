//! The crate's integration tests, linked into one test binary.

::core::cfg_select! { craft_wingman => { ::craft_ai_agents::wingman::host!(); } _ => {
mod action_failures;
mod attachment_key;
mod attachment_mime;
mod automation;
mod automation_roots;
mod backdrop;
mod batch;
mod batch_failures;
mod batch_secrets;
mod bates_remove;
mod button_caption;
mod doc_info_boxes;
mod document_actions;
mod find_text;
mod form_bulk;
mod hostile_args;
mod image_opacity;
mod link_javascript;
mod list_selection;
mod model_3d;
mod model_render;
mod office;
mod optimize_content_boundaries;
mod page_actions;
mod page_templates;
mod portfolio_info;
mod redact_after_stray_q_form;
mod redact_text_after_q;
mod render_warnings;
mod separation_info;
mod sign_certify_first;
mod suggest_outline;
mod text_copy;
mod text_rise;
mod timesheet_compat;
mod unreadable_objects;
}} // wingman:host
