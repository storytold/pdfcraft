use super::bridge::new_comment;
use super::geometry::{drawn_text_box_rect, page_rotation, text_box_rect};
use super::state::{ComposerKind, PageCx};
use super::{CommentPrefs, CommentTool, DocInfo, DocView, Edit, LineEnding, Markup, NoteIcon, Rect, Shape};
use craft::review::ui::thread::{CommentComposer, ComposerClose, ComposerDraft};

/// The floating composer card (new note, new text box, edit). Returns the edit to apply.
pub(crate) fn composer(ui: &mut egui::Ui, view: &mut DocView, info: &DocInfo, prefs: &CommentPrefs) -> Option<Edit> {
    let c = view.session.comments.composer.as_ref()?;
    let page = c.page;
    // Scrolled away: keep the draft until the page is back.
    let xf = view.page_xform(page)?;
    let cx = PageCx { page, xf: &xf, info, prefs, allowed: true, hidden: false };
    let mut anchor = Some(cx.to_screen(c.at));
    let viewport = view.viewport_rect();
    if let ComposerKind::Edit(index) = c.kind
        && let Some(annotation) = info.annotations.iter().find(|a| a.page == page && a.index == index && a.subtype == "FreeText")
    {
        let rect = cx.frame_rect(annotation);
        return edit_on_page(ui, view, page, index, rect, viewport, annotation.contents.as_deref().unwrap_or_default());
    }
    let c = view.session.comments.composer.as_mut()?;
    let title = match c.kind {
        ComposerKind::Note => "Sticky note",
        ComposerKind::TextNote { .. } => "Add comment",
        ComposerKind::TextBox { .. } => "Text box",
        ComposerKind::Callout { .. } => "Callout",
        ComposerKind::Caret { .. } => "Inserted text",
        ComposerKind::Replace => "Replacement text",
        ComposerKind::Edit(_) => "Edit comment",
    };
    // Its comment scrolled out of the document: keep the draft until it is back, rather than
    // pushing the card into the window over the mode bar and toolbar (#4021). An edited comment
    // that is only partly scrolled away keeps its card, at the nearest point inside the document.
    if let Some(at) = anchor
        && !viewport.contains(at)
    {
        let part_visible = matches!(c.kind, ComposerKind::Edit(index) if edited_in_view(&cx, index, viewport));
        if part_visible {
            anchor = Some(at.clamp(viewport.min, viewport.max));
        } else {
            return None;
        }
    }
    let hint = match c.kind {
        ComposerKind::TextBox { .. } | ComposerKind::Callout { .. } => tl!("Type text"),
        ComposerKind::Caret { .. } => tl!("Text to insert"),
        ComposerKind::Replace => tl!("Replacement text"),
        _ => tl!("Add a comment"),
    };
    let draft = match c.kind {
        ComposerKind::Edit(_) => ComposerDraft::Edit,
        _ => ComposerDraft::New,
    };
    let output = CommentComposer::new(anchor, &mut c.text)
        .header(tl!(title), &prefs.author)
        .hint(hint)
        .draft_kind(draft)
        .close(ComposerClose::OnPostOrCancel)
        // The card keeps one size, so its Post button stays inside it near the bottom of the page.
        .fixed_rows()
        .show(ui);
    if output.cancelled {
        view.session.comments.composer = None;
        return None;
    }
    let text = output.posted?;
    let c = view.session.comments.composer.take()?;
    match c.kind {
        ComposerKind::Edit(index) => {
            info.annotations.iter().any(|a| a.page == page && a.index == index).then_some(Edit::SetAnnotationContents { page, index, text })
        }
        ComposerKind::Note => {
            view.session.comments.tool_done = true;
            Some(new_comment(page, prefs, CommentTool::Note, Shape::Note { at: c.at, icon: NoteIcon::Comment }, text))
        }
        ComposerKind::TextNote { quads } => {
            view.session.comments.tool_done = true;
            Some(new_comment(page, prefs, CommentTool::Highlight, Shape::TextMarkup { kind: Markup::Highlight, quads }, text))
        }
        ComposerKind::TextBox { size } => {
            view.session.comments.tool_done = true;
            let rotation = page_rotation(info, page);
            let border = prefs.style(CommentTool::TextBox).width;
            let font_size = prefs.font_size(CommentTool::TextBox).unwrap_or(12.0);
            let rect = match (size, info.pages.get(page)) {
                (Some(size), Some(p)) => drawn_text_box_rect(p, c.at, size, &text, font_size, border),
                _ => text_box_rect(c.at, &text, font_size, rotation),
            };
            Some(new_comment(page, prefs, CommentTool::TextBox, Shape::TextBox { rect, font_size }, text))
        }
        ComposerKind::Callout { point } => {
            view.session.comments.tool_done = true;
            // A callout's leader and box stay in user-space axes (its appearance isn't turned).
            let font_size = prefs.font_size(CommentTool::Callout).unwrap_or(10.0);
            let rect = text_box_rect(c.at, &text, font_size, 0);
            let knee = pdfcraft_engine::callout_knee(rect, point);
            Some(new_comment(page, prefs, CommentTool::Callout, Shape::Callout { rect, knee, point, font_size, ending: LineEnding::OpenArrow }, text))
        }
        ComposerKind::Replace => {
            view.session.comments.tool_done = true;
            let quads = view.session.comments.replace.take()?;
            Some(Edit::ReplaceText {
                page,
                quads,
                text,
                author: prefs.author.clone(),
                strike: prefs.style(CommentTool::ReplaceText),
                // One proposal, one look: the caret, the group's primary, takes the Replace text
                // tool's style as the strikeout does, so a default saved from either part (Make
                // Current Properties Default) applies to the next proposal as a whole.
                caret: prefs.style(CommentTool::ReplaceText),
            })
        }
        ComposerKind::Caret { size } => {
            view.session.comments.tool_done = true;
            let [x, y] = c.at;
            let half = size / 2.0;
            Some(new_comment(page, prefs, CommentTool::Caret, Shape::Caret { rect: [x - half, y - size, x + half, y] }, text))
        }
    }
}

/// Edit the positioned text box on the page. Enter inserts a line; Ctrl/Cmd+Enter or
/// leaving the field commits, while Escape discards the draft.
fn edit_on_page(ui: &mut egui::Ui, view: &mut DocView, page: usize, index: usize, rect: Rect, viewport: Rect, original: &str) -> Option<Edit> {
    if !viewport.intersects(rect) {
        return None;
    }
    let id = ui.scope_id().with(("free-text-on-page", page, index));
    let c = view.session.comments.composer.as_mut()?;
    let mut editor_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(id));
    editor_ui.set_clip_rect(viewport.intersect(rect));
    let focused = ui.memory(|m| m.has_focus(id)) || c.focus;
    let cancel = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let submit = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    let previous_cursor = egui::TextEdit::load_state(ui.ctx(), id).and_then(|state| state.cursor.char_range());
    let response = egui::ScrollArea::vertical()
        .max_height(rect.height())
        .auto_shrink([false, false])
        .show(&mut editor_ui, |ui| {
            let output = egui::TextEdit::multiline(&mut c.text)
                .id(id)
                .hint_text(tl!("Edit text"))
                .desired_rows(1)
                .desired_width(ui.available_width())
                .show(ui);
            if let Some(cursor) = output.cursor_range
                && (output.response.changed() || Some(cursor) != previous_cursor)
            {
                let caret = output.galley.pos_from_cursor(cursor.primary).translate(output.galley_pos.to_vec2());
                ui.scroll_to_rect(caret, None);
            }
            output.response.response
        })
        .inner
        .on_hover_text(tl!("Ctrl+Enter to save, Esc to cancel"));
    // Egui may clear focus for Escape before this widget runs.
    let cancel = cancel || (response.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)));
    let first_frame = std::mem::take(&mut c.focus);
    if first_frame && !cancel && !submit {
        response.request_focus();
    }
    if cancel || submit || (!first_frame && response.lost_focus()) {
        response.surrender_focus();
        let text = view.session.comments.composer.take()?.text;
        if !cancel && text != original {
            return Some(Edit::SetAnnotationContents { page, index, text });
        }
    }
    None
}

/// Whether comment `index` on the composer's page is at least partly inside `viewport`, as drawn.
pub(crate) fn edited_in_view(cx: &PageCx<'_>, index: usize, viewport: Rect) -> bool {
    cx.info.annotations.iter().any(|a| a.page == cx.page && a.index == index && viewport.intersects(cx.screen_rect(a)))
}
