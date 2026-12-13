//! Preference handoff between two live windows. Keep the disk format out of the paint loop:
//! compare borrowed values and copy only changes. The engine (dates, certificates, scripts)
//! and the remembered views already travel with the session in `with_shared`.

use super::PdfCraftApp;
use craft::review::SavedSignature;

// Only fields that are shared in their entirety belong here. Window-local state
// (open documents, selections, active tools, dock, dialogs) stays put.
macro_rules! copy_fields {
    ($to:ident, $from:ident; $($field:ident),+ $(,)?) => {
        $($to.$field = $from.$field;)+
    };
}

fn update<T: Clone + PartialEq>(current: &mut T, from: &T) {
    if current != from {
        current.clone_from(from);
    }
}

fn update_signature(current: &mut Option<SavedSignature>, from: &Option<SavedSignature>) {
    // Image pixels live in a Vec. The painter's content key is computed once on import.
    if let (Some(SavedSignature::Image(a)), Some(SavedSignature::Image(b))) = (&*current, from)
        && a.key() == b.key()
    {
        return;
    }
    update(current, from);
}

impl PdfCraftApp {
    /// Also copy the initial dock and panel choices. They are local from then on.
    pub(crate) fn initialize_window_preferences(&mut self, source: &Self) {
        self.apply_settings(&source.preferences(false));
        self.custom_stamps.clone_from(&source.custom_stamps);
    }

    /// Apply both before lending a child the engine and after the child returns it. The
    /// caller applies reading colours while the receiving window owns the live session.
    pub(crate) fn sync_window_preferences(&mut self, source: &Self) {
        copy_fields!(self, source;
            reopen_last_session, restore_last_view, reload_changed_files, update_check_at_start,
            title_bar_choice, theme_preference, scroll_speed, invert_middle_drag, animation_effects, ui_scale,
            default_mode, view_defaults, combine_view, combine_zoom, organize_zoom, full_screen_fill,
            full_screen_escape_exits, units, show_page_boxes, always_default_view, show_page_edge_shadows,
            show_rulers, show_secured_notice, text_links, show_form_field_reminder, highlight_fields,
            flatten_fill_sign_on_save, ask_to_lock_signatures, fill_text_size, fill_text_color, fill_text_default,
            recent_limit, recent_view, recent_sort,
        );
        update(&mut self.language, &source.language);
        update(&mut self.hotbar.tools, &source.hotbar.tools);
        update(&mut self.pinned_tools, &source.pinned_tools);
        update(&mut self.combine_columns, &source.combine_columns);
        update(&mut self.redact_defaults, &source.redact_defaults);
        update(&mut self.custom_actions, &source.custom_actions);
        update(&mut self.custom_stamps, &source.custom_stamps);
        update(&mut self.sign_graphic, &source.sign_graphic);
        update_signature(&mut self.signature, &source.signature);
        update_signature(&mut self.initials, &source.initials);

        // The OS identities are enumerated by each signing dialog. A change to a file
        // identity must not drop a key-store entry selected in another window.
        let file_id = |id: &&crate::DigitalIdEntry| !id.path.starts_with("keychain:") && !id.path.starts_with("windows:");
        if !self.digital_ids.iter().filter(file_id).eq(source.digital_ids.iter().filter(file_id)) {
            self.digital_ids.retain(|id| !file_id(&id));
            self.digital_ids.extend(source.digital_ids.iter().filter(file_id).cloned());
        }

        if self.pinned.folders != source.pinned.folders {
            self.pinned.restore(&serde_json::json!(source.pinned.folders));
        }
        update(&mut self.pinned.collapsed, &source.pinned.collapsed);
        fn entry(file: &crate::RecentFile) -> (&str, &str, usize, usize) {
            (&file.path, &file.name, file.pages, file.size)
        }
        if !self.recent.iter().map(entry).eq(source.recent.iter().map(entry)) {
            self.recent = source
                .recent
                .iter()
                .map(|file| crate::RecentFile { path: file.path.clone(), name: file.name.clone(), pages: file.pages, size: file.size })
                .collect();
            self.recent_check.restored(self.recent.iter().map(|file| file.path.clone()).collect());
        }

        let (current, other) = (&mut self.comment_prefs, &source.comment_prefs);
        if current.author != other.author
            || current.pinned != other.pinned
            || current.hide_empty_highlight_hover != other.hide_empty_highlight_hover
            || !current.styles().eq(other.styles())
            || !current.font_sizes().eq(other.font_sizes())
        {
            let group = current.group_tool;
            current.clone_from(other);
            current.group_tool = group;
        }
        self.sync_window_drafts(source);
    }

    /// Share the saved defaults without replacing the open dialogs' page selections.
    fn sync_window_drafts(&mut self, source: &Self) {
        let (current, other) = (&mut self.ocr_draft, &source.ocr_draft);
        update(&mut current.language, &other.language);
        update(&mut current.output_folder, &other.output_folder);
        copy_fields!(current, other;
            engine, strategy, output_mode, auto_rotate, deskew, denoise, binarize, skip_text_files, skip_text_pages, force_ocr,
        );
        let (current, other) = (&self.print_draft, &source.print_draft);
        if current.custom_papers != other.custom_papers
            || current.papers.get(current.paper) != other.papers.get(other.paper)
            || current.paper.checked_sub(current.papers.len()) != other.paper.checked_sub(other.papers.len())
            || current.paper_size() != other.paper_size()
            || current.paper_overridden != other.paper_overridden
            || current.setups != other.setups
            || current.duplex != other.duplex
            || current.grayscale != other.grayscale
            || current.collate != other.collate
            || current.custom_scale != other.custom_scale
            || current.size != other.size
            || current.content != other.content
            || current.binding != other.binding
            || current.as_image != other.as_image
            || current.dpi != other.dpi
        {
            self.apply_print(&source.print_preferences());
        }
    }
}
