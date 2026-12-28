//! The Select tool on the page view: the framework's text selection, and the pick of a picture under a click.

use craft::behavior::{CancelReason, Cursor};
use craft::pages::ui::{PageTexts, PlacedPage, TextSelectState, TextSelectTool, TextSelection};
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolKey, ToolPath, ToolPointer};
use craft::ui::primitives::Draw;
use pdfcraft_render::DocInfo;

use crate::canvas::PageXform;
use crate::canvas::image_pick::{PendingPick, PickMode, PickedImage};

/// What a press on the page sets or lets go: the click whose picture is still being looked for, the pictures found,
/// and the selection whose action bar Copy closed.
pub(crate) struct PickSlots<'a> {
    pending: &'a mut Option<PendingPick>,
    picked: &'a mut Vec<PickedImage>,
    dismissed: &'a mut Option<TextSelection>,
}

impl<'a> PickSlots<'a> {
    /// The slots over the view's `pending_pick`, `picked_images` and `actions_dismissed`.
    pub(crate) fn new(pending: &'a mut Option<PendingPick>, picked: &'a mut Vec<PickedImage>, dismissed: &'a mut Option<TextSelection>) -> Self {
        Self { pending, picked, dismissed }
    }

    fn let_go(&mut self) {
        self.picked.clear();
        *self.pending = None;
    }

    fn held(&self) -> bool {
        !self.picked.is_empty() || self.pending.is_some()
    }
}

/// Acrobat's Select tool: [`TextSelectTool`] for the text, plus the picture a click picks (a press nobody's part took
/// reaches the tool). Built per pass over the disjoint fields of the view, so the text layers can be borrowed beside it.
///
/// The pick is set by the press and let go by the first `drag` (the host calls it only past the click distance), so a
/// click keeps it and a drag, a double click and Escape drop it, with nothing carried from one pass to the next in the
/// tool.
pub(crate) struct PageSelectTool<'a> {
    text: TextSelectTool<'a>,
    info: &'a DocInfo,
    picks: PickSlots<'a>,
    xforms: &'a [(usize, PageXform)],
    generation: u64,
    /// Cap multi-click selection at a word (double-click): markup tools mark a double-clicked word
    /// without letting further rapid clicks widen to line/page selections.
    cap_clicks: bool,
    /// Whether `drag` ran in the active gesture: a plain single click without a drag clears the
    /// single-glyph press anchor on release, as production's text selection did.
    dragged: &'a mut bool,
    /// Whether a text selection existed before this press (so Shift-click extends text instead of
    /// toggling pictures).
    had_text_selection: bool,
    column: bool,
}

impl<'a> PageSelectTool<'a> {
    /// The tool over the placed `pages` and their `xforms` (the pages as the view shows them), reading text from
    /// `texts`, keeping its gesture in `text`; `generation` is the document's edit generation, which a pick carries.
    // PLAN: the decisions give no `info`; the view-to-user mapping of the pick needs it (pdf-canvas-w9's arm passes it,
    // and the two pick fields as `PickSlots::new(&mut pending_pick, &mut picked_images)`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pages: &'a [PlacedPage],
        texts: &'a dyn PageTexts,
        text: &'a mut TextSelectState,
        info: &'a DocInfo,
        picks: PickSlots<'a>,
        xforms: &'a [(usize, PageXform)],
        generation: u64,
        dragged: &'a mut bool,
    ) -> Self {
        let had_text_selection = text.selection.is_some();
        Self {
            text: TextSelectTool::new(pages, texts, text),
            info,
            picks,
            xforms,
            generation,
            cap_clicks: false,
            dragged,
            had_text_selection,
            column: false,
        }
    }

    /// The Column Select tool is active.
    pub(crate) fn column(mut self, on: bool) -> Self {
        self.text = self.text.column(on);
        self.column = on;
        self
    }

    /// Markup and redaction tools cap rapid multi-clicks at a word (clicks > 2 act as a single click).
    pub(crate) fn cap_clicks(mut self, on: bool) -> Self {
        self.cap_clicks = on;
        self
    }

    /// A press asks for the picture under it, unless it is a double click or more, which select text.
    /// Ctrl/Cmd-click or Shift-click (when no text is selected) toggles the picture in/out of the
    /// multi-image selection instead of replacing it.
    fn pick(&mut self, pointer: &ToolPointer) {
        if pointer.mods.shift && !pointer.mods.cmd && self.had_text_selection {
            self.picks.let_go();
            return;
        }
        let multi = pointer.mods.cmd || pointer.mods.shift;
        if !multi {
            self.picks.let_go();
        } else {
            *self.picks.pending = None;
        }
        if pointer.clicks >= 2 {
            if multi {
                self.picks.let_go();
            }
            return;
        }
        let Some((page, xf)) = self.xforms.iter().find(|(_, xf)| xf.rect.contains(pointer.pos)) else { return };
        let Some(info_page) = self.info.pages.get(*page) else { return };
        let (vx, vy) = xf.screen_to_view(pointer.pos);
        let u = info_page.view_to_user(vx, vy);
        *self.picks.pending = Some(PendingPick {
            page: *page,
            at: [f64::from(u[0]), f64::from(u[1])],
            generation: self.generation,
            explicit_picture: pointer.mods.cmd,
            mode: if multi { PickMode::Toggle } else { PickMode::Replace },
        });
    }
}

impl CanvasTool for PageSelectTool<'_> {
    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        self.text.cursor(cx)
    }

    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        // A drag replaces the selection without passing through none, so a re-drag over words whose bar Copy closed
        // would keep the bar hidden.
        *self.picks.dismissed = None;
        *self.dragged = false;
        let capped = if self.cap_clicks && pointer.clicks > 2 { pointer.clicks(1) } else { *pointer };
        let action = self.text.press(&capped, cx);
        self.pick(&capped);
        if action == ToolAction::Done && self.picks.pending.is_some() { ToolAction::Claimed } else { action }
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        *self.dragged = true;
        self.picks.let_go();
        self.text.drag(pointer, cx);
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let clicks = if self.cap_clicks && pointer.clicks > 2 { 1 } else { pointer.clicks };
        self.text.release(pointer, cx);
        if !*self.dragged && clicks < 2 && (!pointer.mods.shift || !self.had_text_selection) {
            self.text.key(&ToolKey::Cancel, cx);
        }
        *self.dragged = false;
    }

    fn cancel(&mut self, reason: CancelReason, cx: &mut ToolContext<'_>) {
        *self.dragged = false;
        self.picks.let_go();
        self.text.cancel(reason, cx);
    }

    /// Escape lets go of the picked picture, or of a click whose picture is not known yet, before it clears the text; clearing the text takes it.
    fn key(&mut self, key: &ToolKey, cx: &mut ToolContext<'_>) -> bool {
        if matches!(key, ToolKey::Cancel) && self.picks.held() {
            self.picks.let_go();
            return true;
        }
        // Esc clears a text selection (Select All too) and counts as taken, so full screen stays until the next Esc
        // (#5302, L-318): the text tool answers true only when it had a selection to clear.
        self.text.key(key, cx)
    }

    fn paint(&self, draw: &Draw<'_>, cx: &ToolContext<'_>) {
        // A plain press has an anchor, not a selection yet. The first drag drops the pending pick.
        let holding = cx.gesture_id().is_some() && self.picks.pending.is_some();
        if holding && !self.column && !self.cap_clicks && !cx.mods.alt && !cx.mods.shift {
            return;
        }
        self.text.paint(draw, cx);
    }

    fn command_form(&self) -> ToolPath {
        self.text.command_form()
    }
}
