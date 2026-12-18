//! The crate's integration tests, linked into one test binary. `perf.rs` keeps its own process:
//! its frame-time budgets would charge each measurement for the other tests running beside it.

mod support;

/// Tests that render pixels (`h.render()`) take this first, so only one wgpu device exists at a
/// time. Lavapipe crashes when another test creates its Vulkan instance meanwhile (segfault in
/// `vkCreateSampler` during a concurrent `vkCreateInstance`). On machines without a GPU, wgpu falls
/// back to Microsoft's WARP, whose ARM64 pixel-shader JIT crashes (access violation in
/// `d3d10warp!PixelJitProgram::ClassifyVars`) when two devices compile at once, as on GitHub's
/// Windows 11 ARM64 runner. Hold it for the whole test (declared before the harness, so it's
/// released after the device is dropped).
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn gpu() -> std::sync::MutexGuard<'static, ()> {
    // A test that panicked while holding it leaves nothing to clean up.
    GPU.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod accessibility;
mod actions;
mod agents;
mod animate;
mod attach_picker_target;
mod attachment_row;
mod bates_files;
mod bookmark_position;
mod bookmarks;
mod bulk_fields;
mod buttons;
mod camera;
mod column_select;
mod combine_grid;
mod commands;
mod comment_pin;
mod comments;
mod compare;
mod content;
mod control;
mod create;
mod date_format;
mod dialog_chrome;
mod document_links;
mod edit;
mod editing;
mod editor_taps;
mod embedded_links;
mod export;
mod field_triggers;
mod fill_sign;
mod find_replace;
mod folders;
mod fonts;
mod form_reminder;
mod forms;
#[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
mod hosted;
mod identity;
mod image_opacity;
mod javascript;
mod layer_actions;
mod legacy_settings;
mod links;
mod macos_localizations;
mod marks;
mod min_window;
mod object_properties;
mod object_selection;
mod ocr;
mod open_action;
mod optimize;
mod organize_drag;
#[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
mod page_client;
mod page_scale;
mod page_scale_shared;
mod page_view;
mod pageboxes;
mod pages_panel_drop;
mod panel_snapshots;
mod paragraph_spacing;
mod paste_ownership;
mod pdf_links;
mod pickers;
mod pinned_tools;
mod pointer;
mod portfolio;
mod preferences;
mod prepare;
mod presence;
mod print;
mod print_custom_paper_names;
mod print_late_printer_list;
mod properties_session;
mod protect;
mod reading_colors;
mod recent_files;
mod recovery;
mod redact;
mod reload;
mod room_edit;
mod scan_clean;
mod script_noop;
mod scrollbars;
mod search_position;
mod show_boxes;
mod side_panels;
mod signing;
mod snapshot_tabs;
mod split_view;
mod split_view_edits;
mod split_view_find;
mod split_view_render;
mod stamps;
mod status_layers;
mod text_select;
mod theme;
mod trust_signer;
mod ui;
mod updates;
mod view;
mod viewer;
mod viewer_prefs;
mod xfa;
