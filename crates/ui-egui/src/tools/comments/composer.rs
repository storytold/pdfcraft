use super::bridge::new_comment;
use super::geometry::{drawn_text_box_rect, page_rotation, text_box_rect};
use super::state::{CommentView, Composer, ComposerKind, PageCx};
use super::{Annotation, CommentPrefs, CommentTool, DocInfo, DocView, Edit, LineEnding, Markup, NoteIcon, Rect, Shape};
use crate::PdfCraftApp;
use craft::review::ui::thread::{CommentComposer, ComposerClose, ComposerDraft};
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::keys::Intent;
use craft::ui::runtime::{focus, keys};
use pdfcraft_cos::ObjRef;
use pdfcraft_engine::DocId;

/// The passes within which a card's field has the focus after the card opens.
const OPENING_PASSES: u64 = 2;

/// The floating composer card (new note, new text box, edit). Returns the edit to apply.
///
/// What is typed in it is lost only by its Cancel button:
/// - Leaving the card posts it as one undo step: a click or drag on the pages, the page's menu, Escape, another tool or
///   tab ([`PdfCraftApp::post_left_card`]), or a command that only moves the view, which closes the card.
/// - What reads the document (Save, Print, an export) posts it first, and stops when the document refuses it
///   ([`PdfCraftApp::commit_form_typing`]). Closing asks about it like any unsaved change.
/// - Undo, Redo and other changes of the document leave it open, at the page and comment it is for
///   ([`PdfCraftApp::put_cards_back`]). So does a dialog, which covers it, and a document that refuses it.
pub(crate) fn composer(ui: &mut egui::Ui, view: &mut DocView, info: &DocInfo, prefs: &CommentPrefs) -> Option<Edit> {
    // A command left it: it is posted at the end of the pass.
    if view.session.comments.card_left {
        return None;
    }
    let c = view.session.comments.composer.as_ref()?;
    let page = c.page;
    // Scrolled away: keep the draft until the page is back.
    let xf = view.page_xform(page)?;
    let cx = PageCx { page, xf: &xf, info, prefs, allowed: true, hidden: false };
    let mut anchor = Some(cx.to_screen(c.at));
    let viewport = view.viewport_rect();
    let typewriter_edit = matches!(c.kind, ComposerKind::Edit(index) if info.annotations.iter().any(|a|
        a.page == page && a.index == index && a.subtype == "FreeText" && a.intent.as_deref() == Some("FreeTextTypeWriter")
    ));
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
    let pass = ui.ctx().cumulative_pass_nr();
    let (shown_at, opened_at) = view.session.comments.card_shown;
    let opened_at = if pass > shown_at.saturating_add(1) { pass } else { opened_at };
    view.session.comments.card_shown = (pass, opened_at);
    let draft = match c.kind {
        ComposerKind::Edit(_) if typewriter_edit => ComposerDraft::EditVerbatim,
        ComposerKind::Edit(_) => ComposerDraft::Edit,
        // A new comment's field selects its text as it opens, and the next key would replace what was typed before the
        // card left the screen. An edit's field puts the caret after the text, so the card comes back as one.
        _ if !c.text.trim().is_empty() && pass <= opened_at.saturating_add(OPENING_PASSES) => ComposerDraft::EditVerbatim,
        _ => ComposerDraft::New,
    };
    // The card empties its text however it closes, and reports Cancel, Escape and a command alike. So Escape is taken
    // before the card's field sees it, and a close that is not a press of the card's button keeps the text.
    let ctx = ui.ctx().clone();
    let escaped = view.session.comments.card_field.and_then(|(field, widget)| take_escape(&ctx, field, widget));
    let under: Vec<egui::LayerId> = ctx.viewport(|v| v.this_pass.widgets.layers().filter(|(_, w)| !w.is_empty()).map(|(l, _)| *l).collect());
    // An Escape with the focus on one of the card's buttons, or on nothing, closes the card itself.
    let focused = focus::focused_rec(&ctx).map(|rec| rec.stop.id);
    let escape = [focused, None].iter().any(|id| keys::intents_of(&ctx, *id, false).untaken(&Intent::Cancel));
    let key_press = focus::focused_rec(&ctx)
        .filter(|rec| !rec.stop.text && keys::intents_of(&ctx, Some(rec.stop.id), false).untaken(&Intent::Activate))
        .map(|rec| rec.stop.id);
    let typed = c.text.clone();
    let output = CommentComposer::new(anchor, &mut c.text)
        .header(tl!(title), &prefs.author)
        .hint(hint)
        .draft_kind(draft)
        .close(ComposerClose::OnPostOrCancel)
        // The card keeps one size, so its Post button stays inside it near the bottom of the page.
        .fixed_rows()
        .show(ui);
    let drawn: Vec<egui::Id> =
        ctx.viewport(|v| v.this_pass.widgets.layers().filter(|(l, _)| !under.contains(l)).flat_map(|(_, w)| w.iter().map(|w| w.id)).collect());
    view.session.comments.card_field = focus::focused_rec(&ctx)
        .filter(|rec| rec.stop.text && drawn.contains(&rec.stop.id))
        .and_then(|rec| Some((rec.stop.id, ctx.memory(|m| m.focused())?)));
    if output.cancelled {
        c.text = typed;
    } else if let Some((last, at)) = escaped.as_ref().filter(|(last, _)| !last.is_empty() && c.text == typed) {
        // Escape takes egui's focus from the field, so it leaves text that came in the key's own frame.
        let byte = |at: usize| typed.char_indices().nth(at).map_or(typed.len(), |(byte, _)| byte);
        c.text.replace_range(byte(at.start)..byte(at.end), last);
    }
    view.session.comments.card_dirty = view.session.comments.card_typed(info);
    if output.cancelled || escaped.is_some() {
        let pressed = |id: &egui::Id| key_press == Some(*id) || ctx.read_response(*id).is_some_and(|r| r.clicked());
        if escaped.is_none() && drawn.iter().any(pressed) || !view.session.comments.card_dirty {
            view.session.comments.composer = None;
        } else {
            // A command closes the card a frame before it runs, so whether it leaves the card is known then
            // (`command_ran_over_card`).
            view.session.comments.card_left = escaped.is_some() || escape;
            ctx.request_repaint();
        }
        return None;
    }
    let text = output.posted?;
    let card = view.session.comments.composer.take()?;
    view.session.comments.tool_done |= !matches!(card.kind, ComposerKind::Edit(_));
    post(card, view.session.comments.replace.take(), text, info, prefs)
}

/// Takes an Escape delivered to `field` while it has the focus. Gives the text delivered ahead of it in the same pass and
/// the characters selected in egui's `widget`, which it replaces. An input method composing in the field keeps its own
/// Escape.
fn take_escape(ctx: &egui::Context, field: egui::Id, widget: egui::Id) -> Option<(String, std::ops::Range<usize>)> {
    focus::focused_rec(ctx).filter(|rec| rec.stop.id == field)?;
    let mut intents = keys::intents_of(ctx, Some(field), false);
    if !intents.take(Intent::Cancel) {
        return None;
    }
    keys::settle(ctx, Some(field), &intents);
    let caret = egui::TextEdit::load_state(ctx, widget).and_then(|state| state.cursor.char_range());
    let selected = caret.map_or(usize::MAX..usize::MAX, |range| {
        let [from, to] = range.sorted_cursors();
        from.index.0..to.index.0
    });
    Some((std::iter::from_fn(|| intents.take_text()).map(|t| t.to_string()).collect(), selected))
}

/// The edit posting `text` from `c`; `None` when the comment it edits is gone.
fn post(c: Composer, replace: Option<Vec<[f64; 8]>>, text: String, info: &DocInfo, prefs: &CommentPrefs) -> Option<Edit> {
    let page = c.page;
    match c.kind {
        ComposerKind::Edit(index) => {
            info.annotations.iter().any(|a| a.page == page && a.index == index).then_some(Edit::SetAnnotationContents { page, index, text })
        }
        ComposerKind::Note => Some(new_comment(page, prefs, CommentTool::Note, Shape::Note { at: c.at, icon: NoteIcon::Comment }, text)),
        ComposerKind::TextNote { quads } => {
            Some(new_comment(page, prefs, CommentTool::Highlight, Shape::TextMarkup { kind: Markup::Highlight, quads }, text))
        }
        ComposerKind::TextBox { size } => {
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
            // A callout's leader and box stay in user-space axes (its appearance isn't turned).
            let font_size = prefs.font_size(CommentTool::Callout).unwrap_or(10.0);
            let rect = text_box_rect(c.at, &text, font_size, 0);
            let knee = pdfcraft_engine::callout_knee(rect, point);
            Some(new_comment(page, prefs, CommentTool::Callout, Shape::Callout { rect, knee, point, font_size, ending: LineEnding::OpenArrow }, text))
        }
        ComposerKind::Replace => {
            let quads = replace?;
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
            let [x, y] = c.at;
            let half = size / 2.0;
            Some(new_comment(page, prefs, CommentTool::Caret, Shape::Caret { rect: [x - half, y - size, x + half, y] }, text))
        }
    }
}

/// Whether comment `index` on the composer's page is at least partly inside `viewport`, as drawn.
pub(crate) fn edited_in_view(cx: &PageCx<'_>, index: usize, viewport: Rect) -> bool {
    cx.info.annotations.iter().any(|a| a.page == cx.page && a.index == index && viewport.intersects(cx.screen_rect(a)))
}

/// The text leaving `card` posts, as its Post button would write it; `None` when nothing is typed, or an edit changes
/// nothing or empties the comment.
fn typed_text(card: &Composer, info: &DocInfo) -> Option<String> {
    let mut text = card.text.as_str();
    let mut was = "";
    if let ComposerKind::Edit(index) = card.kind {
        let a = info.annotations.iter().find(|a| a.page == card.page && a.index == index)?;
        was = a.contents.as_deref().unwrap_or_default();
        if a.intent.as_deref() != Some("FreeTextTypeWriter") {
            text = text.trim_end();
        }
    } else {
        text = text.trim_end();
    }
    (!text.trim().is_empty() && text != was && card.text != was).then(|| text.to_owned())
}

impl CommentView {
    /// Whether the open card holds text its document does not have.
    pub(crate) fn card_typed(&self, info: &DocInfo) -> bool {
        self.composer.as_ref().is_some_and(|card| typed_text(card, info).is_some())
    }

    /// Keeps the card open though a command closed it.
    pub(crate) fn keep_card(&mut self, ctx: &egui::Context) {
        self.card_kept_at = Some(ctx.cumulative_frame_nr());
    }

    /// Whether the card was kept open in this frame or the last.
    pub(crate) fn card_kept(&self, ctx: &egui::Context) -> bool {
        self.card_kept_at.is_some_and(|at| ctx.cumulative_frame_nr().saturating_sub(at) <= 1)
    }
}

/// An open card with text typed, and what it is for, while the document changes.
pub(crate) struct HeldCard {
    view: u64,
    card: Composer,
    page: Option<ObjRef>,
    comment: Option<Annotation>,
    /// How many comments the document had.
    comments: usize,
}

impl PdfCraftApp {
    /// Posts the cards the pass left: by a click on the pages or Escape, or for another tool or another tab.
    pub(crate) fn post_left_card(&mut self, ctx: &egui::Context) {
        let at = |app: &Self| app.active.and_then(|i| app.views.get(i)).map(|v| v.view_key());
        let now = (at(self), self.quick_tool);
        let (tab, tool) = self.card_seen.replace(now).unwrap_or(now);
        for i in 0..self.views.len() {
            let Some(view) = self.views.get_mut(i) else { continue };
            // Once per change, so a card the document refuses is not posted again every pass.
            let left = std::mem::take(&mut view.session.comments.card_left) || (tab, tool) != now && tab == Some(view.view_key());
            if !left || view.session.comments.composer.as_ref().is_none_or(|c| c.text.is_empty()) {
                continue;
            }
            self.post_card(ctx, i, tool == self.quick_tool);
            // Split view: the click that left the card for the other pane starts none there.
            if self.active != Some(i)
                && let Some(view) = self.active.and_then(|a| self.views.get_mut(a))
            {
                view.session.comments.composer.take_if(|c| c.text.is_empty());
            }
        }
    }

    /// After a command ran: it leaves the open card, unless the card was kept or a dialog or the palette covers it.
    pub(crate) fn command_ran_over_card(&mut self, ctx: &egui::Context) {
        let covered = self.modal_open() || self.palette_open;
        if let Some(view) = self.active.and_then(|i| self.views.get_mut(i))
            && !covered
            && !view.session.comments.card_kept(ctx)
        {
            view.session.comments.card_left = view.session.comments.composer.is_some();
        }
    }

    /// The cards with text typed in document `id`'s tabs, before the document changes. [`Self::put_cards_back`] opens
    /// them again after it.
    pub(crate) fn hold_cards(&self, id: DocId) -> Vec<HeldCard> {
        let Some(doc) = self.session.get(id) else { return Vec::new() };
        let typed = self.views.iter().filter(|v| v.id == id && v.session.comments.card_typed(&doc.info));
        typed
            .filter_map(|v| {
                let card = v.session.comments.composer.clone()?;
                let page = doc.page_objects().and_then(|pages| pages.get(card.page).copied());
                let comment = match card.kind {
                    ComposerKind::Edit(index) => doc.info.annotations.iter().find(|a| (a.page, a.index) == (card.page, index)).cloned(),
                    _ => None,
                };
                Some(HeldCard { view: v.view_key(), card, page, comment, comments: doc.info.annotations.len() })
            })
            .collect()
    }

    /// Opens the held cards again, on the page and for the comment they were for, wherever those are now. When one is
    /// gone, what is typed is a new note's, on the nearest page.
    pub(crate) fn put_cards_back(&mut self, ctx: &egui::Context, id: DocId, held: Vec<HeldCard>) {
        for HeldCard { view, mut card, page, comment, comments } in held {
            let Some(doc) = self.session.get(id) else { return };
            let Some(view) = self.views.iter_mut().find(|v| v.view_key() == view) else { continue };
            let now = page.and_then(|page| doc.page_objects()?.iter().position(|p| *p == page));
            let same = |a: &&Annotation| {
                comment.as_ref().is_some_and(|was| match (&was.name, &a.name) {
                    (Some(was), Some(is)) => was == is,
                    _ => (&was.subtype, &was.author, &was.contents, was.rect) == (&a.subtype, &a.author, &a.contents, a.rect),
                })
            };
            // One edited in place without a `/NM` still has its place, when none came or went.
            let there = |a: &&Annotation| {
                comment.as_ref().is_some_and(|was| (was.page, was.index, &was.subtype) == (a.page, a.index, &a.subtype))
                    && comments == doc.info.annotations.len()
            };
            let list = &doc.info.annotations;
            match (&card.kind, now, list.iter().find(same).or_else(|| list.iter().find(there))) {
                (ComposerKind::Edit(_), _, Some(a)) => (card.page, card.kind) = (a.page, ComposerKind::Edit(a.index)),
                (ComposerKind::Edit(_), ..) | (_, None, _) => {
                    card.page = now.unwrap_or(card.page).min(doc.info.pages.len().saturating_sub(1));
                    card.kind = ComposerKind::Note;
                }
                (_, Some(page), _) => card.page = page,
            }
            let comments = &mut view.session.comments;
            comments.document_changed(&doc.info);
            comments.composer = Some(card);
            comments.keep_card(ctx);
        }
    }

    /// Posts what is typed in tab `i`'s card, as one undo step. False when the document refused it (it says why): the
    /// card stays, with its text. `tool_done` puts the card's tool down, as Post does.
    pub(crate) fn post_card(&mut self, ctx: &egui::Context, i: usize, tool_done: bool) -> bool {
        let Some(view) = self.views.get_mut(i) else { return true };
        let (id, key, comments) = (view.id, view.view_key(), &mut view.session.comments);
        let Some(info) = self.session.get(id).map(|d| &d.info) else { return true };
        let Some((card, text)) = comments.composer.take_if(|c| typed_text(c, info).is_some()).and_then(|c| typed_text(&c, info).map(|t| (c, t)))
        else {
            return true;
        };
        comments.tool_done = tool_done && !matches!(card.kind, ComposerKind::Edit(_));
        let edit = post(card.clone(), comments.replace.clone(), text, info, &self.comment_prefs);
        let active = self.active.and_then(|a| self.views.get(a)).map(|v| v.view_key());
        self.active = Some(i);
        let posted = edit.is_some_and(|edit| self.apply_edit(ctx, edit));
        self.active = active.and_then(|key| self.tab_with_key(key));
        if posted {
            announce(ctx, tl!("Comment saved").to_owned(), Politeness::Polite);
            // Split view: the document's other tab catches up.
            if let Some(doc) = self.session.get(id) {
                self.views.iter_mut().filter(|v| v.id == id && v.view_key() != key).for_each(|v| v.document_changed(ctx, &doc.info));
            }
        } else if let Some(view) = self.views.get_mut(i) {
            let comments = &mut view.session.comments;
            (comments.composer, comments.tool_done) = (Some(card), false);
            comments.keep_card(ctx);
        }
        posted
    }
}
