//! The Select tool on the page view: the framework's text selection, and the pick of a picture under a click.

use craft::behavior::{CancelReason, Cursor, CursorIcon};
use craft::pages::ui::{PageTextSource as _, PlacedPage, TextSelectState, TextSelectTool, TextSelection, TextSpan};
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolKey, ToolPath, ToolPointer};
use craft::ui::primitives::Draw;
use pdfcraft_render::DocInfo;

use crate::canvas::PageXform;
use crate::canvas::image_pick::{PendingPick, PickedImage};
use crate::canvas::selection::{DocTexts, PointerSelection};

/// What a press on the page sets or lets go: the click whose picture is still being looked for, the picture found,
/// and the selection whose action bar Copy closed.
pub(crate) struct PickSlots<'a> {
    pending: &'a mut Option<PendingPick>,
    picked: &'a mut Option<PickedImage>,
    dismissed: &'a mut Option<TextSelection>,
}

impl<'a> PickSlots<'a> {
    /// The slots over the view's `pending_pick`, `picked_image` and `actions_dismissed`.
    pub(crate) fn new(pending: &'a mut Option<PendingPick>, picked: &'a mut Option<PickedImage>, dismissed: &'a mut Option<TextSelection>) -> Self {
        Self { pending, picked, dismissed }
    }

    fn let_go(&mut self) {
        *self.picked = None;
        *self.pending = None;
    }

    fn held(&self) -> bool {
        self.picked.is_some() || self.pending.is_some()
    }
}

/// Acrobat's Select tool: [`TextSelectTool`] for the text, plus the picture a click picks (a press nobody's part took
/// reaches the tool). Built per pass over the disjoint fields of the view, so the text layers can be borrowed beside it.
///
/// The pick is set by the press and let go by the first `drag` (the host calls it only past the click distance), so a
/// click keeps it and a drag, a double click and Escape drop it, with nothing carried from one pass to the next in the
/// tool.
pub(crate) struct PageSelectTool<'a> {
    pages: &'a [PlacedPage],
    texts: &'a DocTexts<'a>,
    text: &'a mut TextSelectState,
    info: &'a DocInfo,
    picks: PickSlots<'a>,
    xforms: &'a [(usize, PageXform)],
    generation: u64,
    /// Cap multi-click selection at a word (double-click): markup tools mark a double-clicked word
    /// without letting further rapid clicks widen to line/page selections.
    cap_clicks: bool,
    selection: &'a mut PointerSelection,
    column: bool,
}

impl<'a> PageSelectTool<'a> {
    /// The tool over the placed `pages` and their `xforms` (the pages as the view shows them), reading text from
    /// `texts`, keeping its gesture in `text`; `generation` is the document's edit generation, which a pick carries.
    // PLAN: the decisions give no `info`; the view-to-user mapping of the pick needs it (pdf-canvas-w9's arm passes it,
    // and the two pick fields as `PickSlots::new(&mut pending_pick, &mut picked_image)`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pages: &'a [PlacedPage],
        texts: &'a DocTexts<'a>,
        text: &'a mut TextSelectState,
        info: &'a DocInfo,
        picks: PickSlots<'a>,
        xforms: &'a [(usize, PageXform)],
        generation: u64,
        selection: &'a mut PointerSelection,
    ) -> Self {
        Self { pages, texts, text, info, picks, xforms, generation, cap_clicks: false, selection, column: false }
    }

    /// The Column Select tool is active.
    pub(crate) fn column(mut self, on: bool) -> Self {
        self.column = on;
        self
    }

    /// Markup and redaction tools cap rapid multi-clicks at a word (clicks > 2 act as a single click).
    pub(crate) fn cap_clicks(mut self, on: bool) -> Self {
        self.cap_clicks = on;
        self
    }

    fn framework(&mut self) -> TextSelectTool<'_> {
        TextSelectTool::new(self.pages, self.texts, self.text).column(self.column)
    }

    fn page_at(&self, pos: egui::Pos2) -> Option<&'a PlacedPage> {
        self.pages.iter().find(|placed| {
            let (top, bottom) = placed.band;
            placed.rect.contains(pos) && (placed.rect.min.y + top..=placed.rect.min.y + bottom).contains(&pos.y)
        })
    }

    fn adjust_selection(&mut self) {
        self.selection.current = self.text.selection.and_then(|selection| {
            let pieces = self.texts.app(selection.page)?.adjusted(selection)?;
            Some((selection, pieces))
        });
    }

    fn move_focus(&mut self, pos: egui::Pos2) {
        let Some((page, anchor, active)) = self.selection.active else { return };
        let Some(placed) = self.page_at(pos) else { return };
        let Some(app) = self.texts.app(placed.page) else { return };
        let at = placed.to_page(pos);
        let (glyph, flow, pieces) = if placed.page == page {
            let Some(hit) = app.focus(at, anchor, active) else { return };
            hit
        } else {
            let Some(glyph) = app.glyph_at(at) else { return };
            (glyph, active, None)
        };
        self.selection.active = Some((page, anchor, flow));
        let selection = TextSelection::new(page, TextSpan::run(anchor, placed.page, glyph));
        self.text.selection = Some(selection);
        self.selection.current = pieces.map(|pieces| (selection, pieces));
    }

    /// A press asks for the picture under it, unless it is a double click or more, which select text.
    fn pick(&mut self, pointer: &ToolPointer) {
        self.picks.let_go();
        if pointer.clicks >= 2 {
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
        });
    }
}

impl CanvasTool for PageSelectTool<'_> {
    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        let Some(pointer) = cx.pointer else { return Cursor::System(CursorIcon::Default) };
        if self.column || cx.mods.alt {
            return Cursor::System(CursorIcon::Crosshair);
        }
        let over = self.page_at(pointer.pos).and_then(|placed| self.texts.app(placed.page)?.glyph_box_at(placed.to_page(pointer.pos))).is_some();
        Cursor::System(if over { CursorIcon::Text } else { CursorIcon::Default })
    }

    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        // A drag replaces the selection without passing through none, so a re-drag over words whose bar Copy closed
        // would keep the bar hidden.
        *self.picks.dismissed = None;
        self.selection.dragged = false;
        self.selection.active = None;
        self.selection.before = self.selection.current.take();
        let capped = if self.cap_clicks && pointer.clicks > 2 { pointer.clicks(1) } else { *pointer };
        let action = self.framework().press(&capped, cx);
        if capped.mods.shift {
            self.adjust_selection();
        }
        if action == ToolAction::Claimed
            && capped.clicks < 2
            && !capped.mods.alt
            && !capped.mods.shift
            && !self.column
            && let Some(TextSelection { page, span: TextSpan::Run { anchor, .. }, .. }) = self.text.selection
        {
            self.selection.active = Some((page, anchor, None));
        }
        self.pick(&capped);
        if action == ToolAction::Done && self.picks.pending.is_some() { ToolAction::Claimed } else { action }
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        self.selection.dragged = true;
        self.picks.let_go();
        if self.selection.active.is_some() {
            self.move_focus(pointer.pos);
        } else {
            self.framework().drag(pointer, cx);
        }
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let clicks = if self.cap_clicks && pointer.clicks > 2 { 1 } else { pointer.clicks };
        if self.selection.active.is_some() && self.selection.dragged {
            self.move_focus(pointer.pos);
        }
        let positioned = self.text.selection.filter(|_| self.selection.active.is_some() && self.selection.dragged);
        self.framework().release(pointer, cx);
        if positioned.is_some() {
            self.text.selection = positioned;
        } else if pointer.mods.shift {
            self.adjust_selection();
        }
        if !self.selection.dragged && clicks < 2 && !pointer.mods.shift {
            self.framework().key(&ToolKey::Cancel, cx);
        }
        self.selection.dragged = false;
        self.selection.active = None;
        self.selection.before = None;
    }

    fn cancel(&mut self, reason: CancelReason, cx: &mut ToolContext<'_>) {
        self.selection.dragged = false;
        self.selection.active = None;
        self.picks.let_go();
        self.framework().cancel(reason, cx);
        self.selection.current = self.selection.before.take().filter(|(key, _)| Some(*key) == self.text.selection);
    }

    /// Escape lets go of the picked picture, or of a click whose picture is not known yet, before it clears the text; clearing the text takes it.
    fn key(&mut self, key: &ToolKey, cx: &mut ToolContext<'_>) -> bool {
        if matches!(key, ToolKey::Cancel) && self.picks.held() {
            self.picks.let_go();
            return true;
        }
        // Esc clears a text selection (Select All too) and counts as taken, so full screen stays until the next Esc
        // (#5302, L-318): the text tool answers true only when it had a selection to clear.
        let before = self.text.selection;
        let handled = self.framework().key(key, cx);
        if handled && self.text.selection != before {
            if let ToolKey::Nudge { direction, mods, .. } = key
                && direction.y == 0.0
                && mods.shift
                && !mods.alt
                && let (Some(previous), Some(current)) = (before, &mut self.text.selection)
                && let Some(app) = self.texts.app(previous.page)
            {
                app.step(previous, current);
            }
            self.adjust_selection();
        }
        handled
    }

    fn paint(&self, draw: &Draw<'_>, cx: &ToolContext<'_>) {
        // A plain press has an anchor, not a selection yet. The first drag drops the pending pick.
        let holding = cx.gesture_id().is_some() && self.picks.pending.is_some();
        if holding && !self.column && !self.cap_clicks && !cx.mods.alt && !cx.mods.shift {
            return;
        }
        let Some(selection) = self.text.selection else { return };
        let Some(style) = cx.style() else { return };
        self.selection.paint(draw, style.color(style.tokens.color.state.text_selection), self.pages, self.texts, &selection);
        if self.selection.dragged
            && let TextSpan::Column { from, to, .. } = selection.span
            && let Some(placed) = self.pages.iter().find(|placed| placed.page == selection.page)
        {
            use craft::ui::primitives::{PaintShape, StrokeWidth};
            let rect = egui::Rect::from_two_pos(placed.to_screen(from), placed.to_screen(to));
            draw.stroke(&PaintShape::Rect(rect, egui::CornerRadius::ZERO), StrokeWidth::Thin, style.color(style.tokens.color.accent.indicator));
        }
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Command("the Select All command")
    }
}
