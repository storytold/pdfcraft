use super::bridge::new_comment;
use super::geometry::{drawn_text_box_rect, page_rotation, text_box_rect};
use super::state::{CommentView, Composer, ComposerKind, PageCx};
use super::{CommentPrefs, CommentTool, DocInfo, DocView, Edit, LineEnding, Markup, NoteIcon, Rect, Shape};
use crate::PdfCraftApp;
use craft::review::ui::thread::{CommentComposer, ComposerClose, ComposerDraft};
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::keys::Intent;
use craft::ui::runtime::{focus, keys};
use pdfcraft_cos::ObjRef;

/// The floating composer card (new note, new text box, edit). Returns the edit to apply.
///
/// What is typed in it is lost only by its Cancel button:
/// - Leaving the card posts it as one undo step: a click or drag on the pages, the page's menu, Escape, another tool, or
///   another tab.
/// - What reads the document (Save, Print, an export) posts it first, and stops when the document refuses it. So does
///   closing a second view of the document. Closing the document asks, as for any unsaved change.
/// - Every other command, Undo and Redo among them, and a dialog leave it open. It stays with the page and the comment it
///   opened for, by their objects ([`PdfCraftApp::settle_card`]), and closes when that comment is gone: a redaction may
///   have removed its text for good.
pub(crate) fn composer(ui: &mut egui::Ui, view: &mut DocView, info: &DocInfo, prefs: &CommentPrefs) -> Option<Edit> {
    let field = view.session.comments.card_field.take();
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
    let draft = match c.kind {
        ComposerKind::Edit(_) if typewriter_edit => ComposerDraft::EditVerbatim,
        ComposerKind::Edit(_) => ComposerDraft::Edit,
        _ => ComposerDraft::New,
    };
    // The card empties its text however it closes, and reports Cancel, Escape and a command alike. So Escape is taken
    // before the card's field sees it, and a close that is not a press of the card's button keeps the text.
    let ctx = ui.ctx().clone();
    let escaped = field.and_then(|(field, widget, _)| take_escape(&ctx, field, widget));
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
    let focused = focus::focused_rec(&ctx).filter(|rec| rec.stop.text && drawn.contains(&rec.stop.id));
    let focused = focused.and_then(|rec| Some((rec.stop.id, ctx.memory(|m| m.focused())?, field.is_none())));
    // The field selects its text in the pass after the focus comes.
    if let Some((_, widget, came)) = focused
        && (came || field.is_some_and(|(.., came)| came))
    {
        caret_after_text(&ctx, widget, c.text.chars().count());
    }
    // A pass that only measures draws nothing.
    view.session.comments.card_field = if drawn.is_empty() { field } else { focused };
    if output.cancelled {
        c.text = typed;
    } else if let Some((last, at)) = escaped.as_ref().filter(|(last, _)| !last.is_empty() && c.text == typed) {
        // Escape takes egui's focus from the field, so it leaves text that came in the key's own frame.
        let byte = |at: usize| typed.char_indices().nth(at).map_or(typed.len(), |(byte, _)| byte);
        c.text.replace_range(byte(at.start)..byte(at.end), last);
    }
    if output.cancelled || escaped.is_some() {
        let pressed = |id: &egui::Id| key_press == Some(*id) || ctx.read_response(*id).is_some_and(|r| r.clicked());
        view.session.comments.card_field = None;
        if escaped.is_none() && drawn.iter().any(pressed) || !view.session.comments.card_typed() {
            view.session.comments.composer = None;
        } else {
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

/// A field selects its text as it takes the focus, and the next key would replace what was typed before the card came
/// back on the screen: the caret goes after the text.
fn caret_after_text(ctx: &egui::Context, widget: egui::Id, len: usize) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, widget)
        && state.cursor.char_range().is_some_and(|range| !range.is_empty())
    {
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(len))));
        egui::TextEdit::store_state(ctx, widget, state);
    }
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

/// What an open card is for, taken as it opens.
pub(crate) struct CardFor {
    /// Where the card was put, which tells it from the next one.
    at: [f64; 2],
    kind: ComposerKind,
    page: Option<ObjRef>,
    /// The comment being edited; `None` for a new one, and for one without an object of its own.
    comment: Option<ObjRef>,
    /// The text the card opened with.
    text: String,
    /// The document's edit the card's page and index are right for.
    generation: u64,
}

impl CommentView {
    /// Whether the person changed the open card's text, and left some.
    pub(crate) fn card_typed(&self) -> bool {
        self.composer.as_ref().is_some_and(|c| {
            let opened = self.card.as_ref().filter(|card| (card.at, &card.kind) == (c.at, &c.kind)).map(|card| card.text.as_str());
            let opened = if matches!(c.kind, ComposerKind::Edit(_)) { opened.unwrap_or(&c.text) } else { "" };
            c.text != opened && !c.text.trim().is_empty()
        })
    }

    /// Whether the open card has text typed and finds its place again after the document changed. The card of a comment
    /// without an object of its own is kept only while its place in the page's list is the same.
    pub(crate) fn card_follows(&self) -> bool {
        let edits = self.composer.as_ref().is_some_and(|c| matches!(c.kind, ComposerKind::Edit(_)));
        self.card_typed() && (!edits || self.card.as_ref().is_some_and(|card| card.comment.is_some()))
    }
}

impl PdfCraftApp {
    /// Notes what tab `i`'s card is for as it opens, before it is drawn. After the document changed, finds the card's page
    /// and comment again by their objects. An edit card closes when its comment is gone. A new comment's card with text
    /// typed stays when its page is gone, as a note on the nearest one.
    pub(crate) fn settle_card(&mut self, i: usize) {
        let Some(view) = self.views.get_mut(i) else { return };
        let Some(doc) = self.session.get(view.id) else { return };
        let generation = doc.edit_generation();
        let comments = &mut view.session.comments;
        let changed = comments.card.as_ref().is_some_and(|card| card.generation != generation);
        if changed && !comments.card_follows() {
            comments.document_changed(&doc.info);
        }
        let typed = comments.card_typed();
        let Some(c) = comments.composer.as_mut() else { return comments.card = None };
        let index = if let ComposerKind::Edit(index) = c.kind { Some(index) } else { None };
        let known = comments.card.take().filter(|card| (card.at, &card.kind) == (c.at, &c.kind));
        let Some(mut card) = known else {
            let page = doc.page_objects().and_then(|pages| pages.get(c.page).copied());
            let comment = index.and_then(|index| *doc.annotation_objects()?.get(c.page)?.get(index)?);
            let text = if index.is_some() { c.text.clone() } else { String::new() };
            comments.card = Some(CardFor { at: c.at, kind: c.kind.clone(), page, comment, text, generation });
            return;
        };
        if std::mem::replace(&mut card.generation, generation) != generation {
            if let Some(mut index) = index {
                if let Some(comment) = card.comment {
                    let place = doc.annotation_objects().and_then(|pages| {
                        pages.iter().enumerate().find_map(|(page, list)| Some((page, list.iter().position(|r| *r == Some(comment))?)))
                    });
                    let Some(place) = place else { return comments.composer = None };
                    (c.page, index) = place;
                }
                c.kind = ComposerKind::Edit(index);
                if !typed && let Some(a) = doc.info.annotations.iter().find(|a| (a.page, a.index) == (c.page, index)) {
                    c.text = a.contents.clone().unwrap_or_default();
                    card.text.clone_from(&c.text);
                }
            } else if let Some(page) = card.page.and_then(|page| doc.page_objects()?.iter().position(|p| *p == page)) {
                c.page = page;
            } else if typed {
                (c.page, c.kind) = (c.page.min(doc.info.pages.len().saturating_sub(1)), ComposerKind::Note);
            } else {
                return comments.composer = None;
            }
            card.kind = c.kind.clone();
        }
        comments.card = Some(card);
    }

    /// Posts the cards the pass left: by a click on the pages or Escape, or for another tool or another tab.
    pub(crate) fn post_left_card(&mut self, ctx: &egui::Context) {
        let at = |app: &Self| app.active.and_then(|i| app.views.get(i)).map(|v| v.view_key());
        let now = (at(self), self.quick_tool);
        let (tab, tool) = self.card_seen.replace(now).unwrap_or(now);
        for i in 0..self.views.len() {
            self.settle_card(i);
            let Some(view) = self.views.get_mut(i) else { continue };
            // Once per change, so a card the document refuses is not posted again every pass.
            let left = std::mem::take(&mut view.session.comments.card_left) || (tab, tool) != now && tab == Some(view.view_key());
            if !left || !view.session.comments.card_typed() {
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

    /// Posts what is typed in tab `i`'s card, as one undo step. False when the document refused it (it says why): the
    /// card stays, with its text. `tool_done` puts the card's tool down, as Post does.
    pub(crate) fn post_card(&mut self, ctx: &egui::Context, i: usize, tool_done: bool) -> bool {
        self.settle_card(i);
        let Some(view) = self.views.get_mut(i).filter(|v| v.session.comments.card_typed()) else { return true };
        let (id, key, comments) = (view.id, view.view_key(), &mut view.session.comments);
        let (Some(info), Some(c), card) = (self.session.get(id).map(|d| &d.info), comments.composer.take(), comments.card.take()) else {
            return true;
        };
        // As the card's own button writes it: a typewriter comment as typed, another without the spaces at its end.
        let edited = info.annotations.iter().find(|a| c.kind == ComposerKind::Edit(a.index) && a.page == c.page);
        let verbatim = edited.is_some_and(|a| a.intent.as_deref() == Some("FreeTextTypeWriter"));
        let text = if verbatim { c.text.clone() } else { c.text.trim_end().to_owned() };
        comments.tool_done = tool_done && !matches!(c.kind, ComposerKind::Edit(_));
        let edit = post(c.clone(), comments.replace.clone(), text, info, &self.comment_prefs);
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
            (comments.composer, comments.card, comments.tool_done) = (Some(c), card, false);
        }
        posted
    }
}
