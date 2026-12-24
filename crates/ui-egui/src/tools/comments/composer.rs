use super::bridge::new_comment;
use super::geometry::{drawn_text_box_rect, page_rotation, text_box_rect};
use super::state::{CommentView, Composer, ComposerKind, PageCx};
use super::{CommentPrefs, CommentTool, DocInfo, DocView, Edit, LineEnding, Markup, NoteIcon, Rect, Shape};
use crate::PdfCraftApp;
use craft::review::ui::thread::{CommentComposer, ComposerClose, ComposerDraft};
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::keys::Intent;
use craft::ui::runtime::{focus, keys};

/// The floating composer card (new note, new text box, edit). Returns the edit to apply.
pub(crate) fn composer(ui: &mut egui::Ui, view: &mut DocView, info: &DocInfo, prefs: &CommentPrefs) -> Option<Edit> {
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
    // The card empties its text however it closes, and reports Cancel, Escape, a command and a dialog opening over it
    // alike. Only Cancel discards what is typed, so Escape is taken before the card's field sees it, and any other close that is not a press of the card's button keeps the text.
    let ctx = ui.ctx().clone();
    let escaped = view.session.comments.card_field.and_then(|field| take_escape(&ctx, field));
    let under: Vec<egui::LayerId> = ctx.viewport(|v| v.this_pass.widgets.layers().filter(|(_, w)| !w.is_empty()).map(|(l, _)| *l).collect());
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
    view.session.comments.card_field = focus::focused_rec(&ctx).filter(|rec| rec.stop.text && drawn.contains(&rec.stop.id)).map(|rec| rec.stop.id);
    if output.cancelled {
        c.text = typed;
    } else if let Some(last) = escaped.as_ref().filter(|_| c.text == typed) {
        // Escape takes egui's focus from the field, so it leaves text that came in the key's own frame.
        c.text.push_str(last);
    }
    if output.cancelled || escaped.is_some() {
        let pressed = |id: &egui::Id| key_press == Some(*id) || ctx.read_response(*id).is_some_and(|r| r.clicked());
        if escaped.is_none() && drawn.iter().any(pressed) || !view.session.comments.card_typed(info) {
            view.session.comments.composer = None;
        } else {
            view.session.comments.card_left = true;
        }
        return None;
    }
    let text = output.posted?;
    let card = view.session.comments.composer.take()?;
    view.session.comments.tool_done |= !matches!(card.kind, ComposerKind::Edit(_));
    post(card, view.session.comments.replace.take(), text, info, prefs)
}

/// Takes an Escape delivered to `field` while it has the focus, and gives the text delivered ahead of it in the same
/// pass. An input method composing in the field keeps its own Escape.
fn take_escape(ctx: &egui::Context, field: egui::Id) -> Option<String> {
    focus::focused_rec(ctx).filter(|rec| rec.stop.id == field)?;
    let mut intents = keys::intents_of(ctx, Some(field), false);
    if !intents.take(Intent::Cancel) {
        return None;
    }
    keys::settle(ctx, Some(field), &intents);
    Some(std::iter::from_fn(|| intents.take_text()).map(|t| t.to_string()).collect())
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
}

impl PdfCraftApp {
    /// Posts the card the pass left: by a click on the pages, Escape, another tool or another tab.
    pub(crate) fn post_left_card(&mut self, ctx: &egui::Context) {
        let at = |app: &Self| app.active.and_then(|i| app.views.get(i)).map(|v| v.view_key());
        let now = (at(self), self.quick_tool);
        let (tab, tool) = self.card_seen.replace(now).unwrap_or(now);
        let asked = self.active.and_then(|i| self.views.get_mut(i)).is_some_and(|v| std::mem::take(&mut v.session.comments.card_left));
        // Once per change, so a card the document refuses is not posted again every pass.
        if (asked || (tab, tool) != now)
            && let Some(i) = tab.and_then(|key| self.tab_with_key(key))
        {
            let typed = self.views.get(i).and_then(|v| v.session.comments.composer.as_ref()).is_some_and(|c| !c.text.is_empty());
            self.post_card(ctx, i, tool == self.quick_tool);
            // Split view: the click that left the card for the other pane starts none there.
            if typed
                && self.active != Some(i)
                && let Some(view) = self.active.and_then(|a| self.views.get_mut(a))
            {
                view.session.comments.composer.take_if(|c| c.text.is_empty());
            }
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
            view.session.comments.composer = Some(card);
            view.session.comments.tool_done = false;
        }
        posted
    }
}
