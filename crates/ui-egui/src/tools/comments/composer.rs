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
/// - What reads the document (Save, Print, an export) and any other edit of it post it first. What reads the document
///   stops when the document refuses the card, which stays open. So does closing a second view of the document. Closing the document asks, as for any unsaved change.
/// - Every other command and a dialog leave it open. So do Undo and Redo, while its page and its comment are the same
///   objects ([`PdfCraftApp::settle_card`]).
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
    /// The card's page, place and kind, which tell it from the next one.
    card: (usize, [f64; 2], ComposerKind),
    /// The load of the document, the page's object and, for an edit, the comment's.
    objects: (u64, Option<ObjRef>, Option<ObjRef>),
    /// The text the card opened with.
    text: String,
    /// The state of the document `objects` were last seen in.
    generation: u64,
}

impl CardFor {
    fn is_of(&self, c: &Composer) -> bool {
        self.card == (c.page, c.at, c.kind.clone())
    }

    /// Whether the card edits a comment with an object of its own.
    pub(crate) fn has_comment(&self) -> bool {
        self.objects.2.is_some()
    }
}

impl CommentView {
    /// Whether the person changed the open card's text, and left some.
    pub(crate) fn card_typed(&self) -> bool {
        self.composer.as_ref().is_some_and(|c| {
            let opened = self.card.as_ref().filter(|card| card.is_of(c)).map(|card| card.text.as_str());
            let opened = if matches!(c.kind, ComposerKind::Edit(_)) { opened.unwrap_or(&c.text) } else { "" };
            c.text != opened && !c.text.trim().is_empty()
        })
    }
}

impl PdfCraftApp {
    /// Notes what tab `i`'s card is for as it opens, before it is drawn. Closes it once Undo, Redo or a reload left another
    /// object there (a comment without one can't be told from another), or, before anything is typed, another text.
    pub(crate) fn settle_card(&mut self, i: usize) {
        let Some(view) = self.views.get_mut(i) else { return };
        let comments = &mut view.session.comments;
        let (Some(c), Some(doc)) = (&comments.composer, self.session.get(view.id)) else { return comments.card = None };
        let generation = doc.content_generation();
        let known = comments.card.take_if(|card| !card.is_of(c) || card.generation != generation).filter(|card| card.is_of(c));
        if comments.card.is_some() {
            return;
        }
        let edited = if let ComposerKind::Edit(index) = c.kind { Some(index) } else { None };
        let page = doc.page_objects().and_then(|pages| pages.get(c.page).copied());
        let objects = (doc.reload_generation(), page, edited.and_then(|index| doc.annotation_object(c.page, index)));
        let text = match known {
            None if edited.is_some() => c.text.clone(),
            None => String::new(),
            Some(card) if card.objects == objects && (edited.is_none() || card.has_comment()) => card.text,
            Some(_) => return comments.composer = None,
        };
        let comment = doc.info.annotations.iter().find(|a| a.page == c.page && Some(a.index) == edited);
        if comment.is_some_and(|a| c.text == text && a.contents.as_deref().unwrap_or_default() != text) {
            return comments.composer = None;
        }
        comments.card = Some(CardFor { card: (c.page, c.at, c.kind.clone()), objects, text, generation });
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
        }
    }

    /// Posts what is typed in the cards of document `id`, in each of its tabs. False when it refused one, which does not keep
    /// the others from being posted.
    pub(crate) fn post_cards(&mut self, ctx: &egui::Context, id: pdfcraft_engine::DocId) -> bool {
        let refused = |app: &mut Self, i: usize| app.views.get(i).is_some_and(|v| v.id == id) && !app.post_card(ctx, i, true);
        (0..self.views.len()).filter(|&i| refused(self, i)).count() == 0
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
        let tool_done = tool_done && !matches!(c.kind, ComposerKind::Edit(_));
        let edit = post(c.clone(), comments.replace.clone(), text, info, &self.comment_prefs);
        let active = self.active.and_then(|a| self.views.get(a)).map(|v| v.view_key());
        self.active = Some(i);
        let before = self.session.get(id).map(|d| d.content_generation());
        let posted = self.with_pass_state_aside(i, |app| {
            if let Some(view) = app.views.get_mut(i) {
                view.session.comments.tool_done = tool_done;
            }
            edit.is_some_and(|edit| app.apply_edit_alone(ctx, edit).is_ok())
        });
        self.active = active.and_then(|key| self.tab_with_key(key));
        if posted {
            announce(ctx, tl!("Comment saved").to_owned(), Politeness::Polite);
            // Split view: the document's other tab catches up. The card typed there is for what it was: a post moves nothing.
            if let Some(doc) = self.session.get(id) {
                for v in self.views.iter_mut().filter(|v| v.id == id && v.view_key() != key) {
                    let comments = &mut v.session.comments;
                    if comments.card_typed()
                        && let Some(card) = comments.card.as_mut().filter(|card| Some(card.generation) == before)
                    {
                        card.generation = doc.content_generation();
                    }
                    v.document_changed(ctx, &doc.info);
                }
            }
        } else if let Some(view) = self.views.get_mut(i) {
            let comments = &mut view.session.comments;
            (comments.composer, comments.card) = (Some(c), card);
        }
        posted
    }
}
