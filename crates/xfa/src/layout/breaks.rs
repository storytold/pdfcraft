//! A subform instance's `breakBefore` and `breakAfter` (XFA 3.3, "Break Conditions", pp. 269-270;
//! "Break to Empty pageArea or contentArea", pp. 361-362; "Break on Exit", p. 365).

use super::pages::{Dest, TargetKeys};
use super::{Ctx, Layouter, Subform, XfaError};
use crate::model::BreakMode;

impl Layouter<'_> {
    /// Move on as the `breakBefore` of an instance of `sf` says, before it is laid out in a
    /// container laid out with `ctx` at `depth`, with the break's leader and trailer. The root
    /// subform (`depth` 0) always starts a new page and content area, so its `startNew` has no
    /// effect (p. 362).
    pub(super) fn break_before(&mut self, sf: &Subform, ctx: &Ctx, depth: usize) -> Result<(), XfaError> {
        if !sf.break_before_page {
            return Ok(());
        }
        self.ready_break_extras(&sf.break_before_mode, ctx, depth);
        let root_mode;
        let mode = if depth == 0 && sf.break_before_mode.start_new {
            root_mode = BreakMode { start_new: false, ..sf.break_before_mode.clone() };
            &root_mode
        } else {
            &sf.break_before_mode
        };
        let broke = self.apply_break(sf.break_before_target.as_deref(), mode, false);
        self.break_extras = None;
        broke
    }

    /// Move on as the `breakAfter` of an instance of `sf` says, once it is laid out.
    pub(super) fn break_after(&mut self, sf: &Subform, ctx: &Ctx, depth: usize) -> Result<(), XfaError> {
        if !sf.break_after_page {
            return Ok(());
        }
        self.ready_break_extras(&sf.break_after_mode, ctx, depth);
        let broke = self.apply_break(sf.break_after_target.as_deref(), &sf.break_after_mode, true);
        self.break_extras = None;
        broke
    }

    /// One break. A page or content area the flow has placed nothing in yet is the new one
    /// already, so the flow stays there, unless `startNew` asks for a fresh one after the layout
    /// has started. A target the flow is already in is kept unless `startNew` is set. `after`: a
    /// `breakAfter`, which leaves what was just laid out behind whether or not it placed anything.
    fn apply_break(&mut self, target: Option<&str>, mode: &BreakMode, after: bool) -> Result<(), XfaError> {
        if mode.content_area {
            return self.break_to_content(target, mode.start_new, after);
        }
        let idx = target.and_then(|t| self.find_page_area(t));
        if let Some(t) = target
            && idx.is_none()
            && !self.on_page_area(t)
        {
            self.warn_once(format!("a break names {t}, which names no page area left to use; it moves to the next page"));
        }
        if let Some(idx) = idx {
            self.select_break_area(idx);
        }
        let on_target = target.is_some_and(|t| self.on_page_area(t));
        let fresh = mode.start_new && self.flow_started();
        if on_target && !mode.start_new {
            return Ok(());
        }
        if after || fresh || self.page_has_flow() {
            return self.break_frames_to(0.0, true, idx);
        }
        if let Some(idx) = idx
            && self.cur.as_ref().is_some_and(|c| c.area != idx)
        {
            self.switch_empty_page(idx, 0)?;
        }
        Ok(())
    }

    /// A `targetType="contentArea"` break: to the content area `target` names, or the next one.
    /// A named target counts as an explicit page-area choice for later pages. When reaching it
    /// needs a new page and its page area has none left, another page area with a content area
    /// of that name takes it, or else the flow moves to the next page, as for a page-area target.
    fn break_to_content(&mut self, target: Option<&str>, start_new: bool, after: bool) -> Result<(), XfaError> {
        let keys = target.and_then(TargetKeys::of);
        let named = keys.and_then(|k| self.find_content_area(k));
        if let Some(t) = target
            && named.is_none()
        {
            self.warn_once(format!("a break names {t}, which is no content area; it moves to the next one"));
        }
        let (Some(keys), Some((idx, i))) = (keys, named) else {
            let placed = self.cur.as_ref().is_some_and(|c| c.placed);
            if after || placed || (start_new && self.flow_started()) {
                return self.break_frames_into(0.0, Dest::Next);
            }
            return Ok(());
        };
        let here = self.cur.as_ref().map(|c| (c.area, c.content));
        if here == Some((idx, i)) && !start_new {
            self.select_break_area(idx);
            return Ok(());
        }
        let later_here = here.is_some_and(|(area, content)| area == idx && i > content);
        let usable = if later_here || self.area_left(idx) { Some((idx, i)) } else { self.content_area_left(keys) };
        let Some((idx, i)) = usable else {
            let t = target.unwrap_or_default();
            self.warn_once(format!("a break names {t}, whose page area has no page left; it moves to the next page"));
            return self.break_frames(0.0, true);
        };
        self.select_break_area(idx);
        let fresh = start_new && self.flow_started();
        if !after && !fresh && !self.page_has_flow() && here.is_some_and(|(area, _)| area != idx) {
            return self.switch_empty_page(idx, i);
        }
        self.break_frames_into(0.0, Dest::Content(idx, i))
    }

    /// The page area and content area `keys` names: on the current page if it has one, else on
    /// the first page area that may start another page.
    fn find_content_area(&self, keys: TargetKeys<'_>) -> Option<(usize, usize)> {
        let current = self.cur.as_ref().map(|c| c.area);
        current.and_then(|idx| self.content_in(idx, keys)).or_else(|| self.content_area_left(keys))
    }

    /// The first page area that may start another page and has a content area `keys` names.
    fn content_area_left(&self, keys: TargetKeys<'_>) -> Option<(usize, usize)> {
        (0..self.areas.len()).filter(|&i| self.area_left(i)).find_map(|idx| self.content_in(idx, keys))
    }

    /// The content area of page area `idx` that `keys` names.
    fn content_in(&self, idx: usize, keys: TargetKeys<'_>) -> Option<(usize, usize)> {
        self.areas.get(idx)?.content_names.iter().position(|(name, id)| keys.names(name.as_deref(), id.as_deref())).map(|i| (idx, i))
    }

    /// Whether the current page is of the page area `target` names.
    fn on_page_area(&self, target: &str) -> bool {
        let Some(keys) = TargetKeys::of(target) else { return false };
        self.cur.as_ref().and_then(|c| self.areas.get(c.area)).is_some_and(|a| keys.names(a.name.as_deref(), a.id.as_deref()))
    }

    /// Whether the flow has placed anything yet, on this page or an earlier one.
    fn flow_started(&self) -> bool {
        self.pages.len() > 1 || self.page_has_flow()
    }
}
