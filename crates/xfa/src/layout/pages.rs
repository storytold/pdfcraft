#[cfg(test)]
use super::EMBED_COPIED;
use super::items::{Action, Item, Page, UNDERLINE_DROP, Widget, WidgetKind};
use super::leaders::BreakExtras;
use super::{
    Block, Border, Common, Ctx, Cursor, FlowMark, Font, Frame, Layouter, MAX_DRAW_CHARS, MAX_ITEMS, MAX_MEASURES, MAX_PAGES, Node, PAGE_COUNT_MARK,
    PageMinimums, PageRole, Para, Rc, Rect, SomIndices, Views, XfaError, data_path, text,
};

/// The bytes of text a widget owns: its own copy of the field's tooltip, value, default, names,
/// check box and radio values, display pattern, and the text in its kind (choice options, date and
/// time patterns, radio group, button caption) and action (a script or URL), which
/// [`super::MAX_WIDGET_TEXT_BYTES`] bounds in all.
fn widget_text_bytes(w: &Widget) -> usize {
    let opt = |t: &Option<String>| t.as_ref().map_or(0, String::len);
    let kind = match &w.kind {
        WidgetKind::Choice { options, .. } => {
            options.iter().fold(0usize, |n, (value, shown)| n.saturating_add(value.len()).saturating_add(shown.len()))
        }
        WidgetKind::Date(p) | WidgetKind::Time(p) => p.len(),
        WidgetKind::CheckBox { on, .. } => on.len(),
        WidgetKind::Radio { group, on, .. } => group.len().saturating_add(on.len()),
        WidgetKind::Button { caption } => caption.len(),
        _ => 0,
    };
    let action = match &w.action {
        Some(Action::Url(s) | Action::Script(s)) => s.len(),
        _ => 0,
    };
    [opt(&w.tooltip), opt(&w.value), opt(&w.default), opt(&w.display_date), w.name.len(), w.som.len(), kind, action]
        .into_iter()
        .chain(w.items.iter().map(String::len))
        .fold(0usize, usize::saturating_add)
}

/// What a break `target` names: an `#id`, or a name or a SOM path whose last segment is one.
#[derive(Clone, Copy)]
pub(super) struct TargetKeys<'a> {
    raw: &'a str,
    leaf: &'a str,
    /// The last part is an `#id` (`#PA1`, `pageSet.#PA1`): only an `id` matches. In
    /// `#pageSet.Page3[0]` the `#` starts a SOM path and the last part is a name.
    by_id: bool,
}

impl<'a> TargetKeys<'a> {
    pub(super) fn of(target: &'a str) -> Option<Self> {
        let raw = target.trim().trim_start_matches('#');
        let last = target.trim().rsplit('.').next().unwrap_or(raw).trim();
        let by_id = last.starts_with('#');
        let leaf = last.split('[').next().unwrap_or(last).trim().trim_start_matches('#');
        (!leaf.is_empty()).then_some(TargetKeys { raw, leaf, by_id })
    }

    /// Whether an object with this `name` and `id` is the one named. A plain name also matches
    /// an `id`, as a name-only lookup would miss an object that has only an id.
    pub(super) fn names(&self, name: Option<&str>, id: Option<&str>) -> bool {
        [self.leaf, self.raw].iter().any(|k| id == Some(k) || (!self.by_id && name == Some(k)))
    }
}

/// Where a break moves the flow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Dest {
    /// The next content area, or a new page after the last.
    Next,
    /// A new page, of the page area untargeted pages use.
    Page,
    /// A new page of page area `0`.
    PageOf(usize),
    /// Content area `1` of page area `0`: later on this page when it is one, else a new page.
    Content(usize, usize),
}

/// Most pages of master content only made in a row while looking for one to flow onto.
const MAX_MASTER_ONLY_RUN: usize = 64;

impl Layouter<'_> {
    pub(super) fn warn_once(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        if self.warned.insert(m.clone()) && self.warnings.len() < 100 {
            self.warnings.push(m);
        }
    }

    /// Say once when `c`'s `relevant` names a view other than print, which is drawn as if it
    /// didn't: for drawn objects, flowed subforms and table rows alike.
    pub(super) fn warn_other_views(&mut self, c: &Common) {
        if let Some(other) = &c.relevant_other {
            self.warn_once(format!("the form limits some objects to views other than print (relevant \"{other}\"); they are drawn as if it didn't"));
        }
    }

    fn page_no(&self) -> usize {
        self.pages.len()
    }

    /// The text an embedded field `id` shows, at most `max` bytes of a field value (the page
    /// number and count are a few bytes; the text layout cuts them): its first instance's.
    pub(super) fn embed(&self, id: &str, max: usize) -> String {
        self.embed_in(id, max, "")
    }

    /// [`Self::embed`] in text laid out at `scope` (the SOM of what holds it): a field in a
    /// repeating subform shows the value of the instance the text is in, the one whose data path
    /// takes the instance numbers `scope` gives the same names.
    pub(super) fn embed_in(&self, id: &str, max: usize, scope: &str) -> String {
        let v = match self.tpl.page_roles.iter().find(|(i, _)| i == id).map(|(_, r)| *r) {
            Some(PageRole::Number) => self.page_no().to_string(),
            Some(PageRole::Count) => PAGE_COUNT_MARK.to_string(),
            None => match self.values.get(id) {
                None => String::new(),
                Some(src) => {
                    let at = super::common::instance_path(&src.path, &data_path(self.tpl, scope));
                    if at == src.path {
                        // A list's labels are made once, not for each span that embeds it.
                        src.first_labelled(max, &self.label_cache).unwrap_or_else(|| text::prefix(&src.value, max).to_string())
                    } else {
                        let shown = src.shown(src.data_value(self.data, &at));
                        match &src.labels {
                            Some(labels) => labels.display(&shown, max),
                            None => text::prefix(&shown, max).to_string(),
                        }
                    }
                }
            },
        };
        #[cfg(test)]
        EMBED_COPIED.with(|c| c.set(c.get().saturating_add(v.len() as u64)));
        v
    }

    /// `TooLarge` once the measurement budget is spent (sizes measured after that are guesses).
    pub(super) fn check_measures(&self) -> Result<(), XfaError> {
        if self.measures.get() > MAX_MEASURES {
            return Err(XfaError::TooLarge("the form is nested too deeply to lay out".into()));
        }
        Ok(())
    }

    /// `TooLarge` once the draw phase has laid out far more text than a real form does.
    pub(super) fn check_drawn_chars(&self) -> Result<(), XfaError> {
        if self.drawn_chars.get() > MAX_DRAW_CHARS {
            return Err(XfaError::TooLarge("the form draws far more text than the reader lays out".into()));
        }
        Ok(())
    }

    /// Put `item` on the last page, shown where what it is inside is shown ([`Self::views`]): a
    /// field's widget carries that itself, anything else drawn only on screen or only in print
    /// goes in an [`Item::Only`], and what shows nowhere isn't put at all.
    pub(super) fn push(&mut self, item: Item) -> Result<(), XfaError> {
        self.check_measures()?;
        self.items += 1;
        if self.items > MAX_ITEMS {
            return Err(XfaError::TooLarge("the form has too many objects to lay out".into()));
        }
        if let Item::Widget(w) = &item {
            self.text_bytes = self.text_bytes.saturating_add(widget_text_bytes(w));
            if self.text_bytes > super::MAX_WIDGET_TEXT_BYTES {
                return Err(XfaError::TooLarge("the form's fields hold too much text together to lay out".into()));
            }
        }
        let views = self.views;
        let item = match item {
            Item::Widget(mut w) => {
                w.views = views;
                Item::Widget(w)
            }
            other if views == Views::ALL => other,
            _ if !views.any() => return Ok(()),
            other => Item::Only { views, item: Box::new(other) },
        };
        if let Some(p) = self.pages.last_mut() {
            p.items.push(item);
        }
        Ok(())
    }

    pub(super) fn push_block(&mut self, b: Block) -> Result<(), XfaError> {
        for s in b.spans {
            if s.face.underline {
                let w = s.face.width(&s.text);
                let y = s.baseline + s.face.size * UNDERLINE_DROP;
                self.push(Item::Line { from: (s.x, y), to: (s.x + w, y), width: (s.face.size * 0.06).max(0.3), color: s.face.color, dashed: false })?;
            }
            if !s.text.trim().is_empty() {
                self.push(Item::Text(s))?;
            }
        }
        Ok(())
    }

    // ───────────────────────────────────────────────────────────────────────── pages

    /// Find the `pageArea` index matching a `target` attribute (by `name` or `#id`, or the final
    /// SOM segment), preferring an area whose `occur_max` is not yet exhausted.
    pub(super) fn find_page_area(&self, target: &str) -> Option<usize> {
        let keys = TargetKeys::of(target)?;
        (0..self.areas.len()).find(|&i| {
            let Some(area) = self.areas.get(i) else { return false };
            keys.names(area.name.as_deref(), area.id.as_deref()) && self.area_left(i)
        })
    }

    /// Whether page area `idx` may start another page (its `occur max` is not used up).
    pub(super) fn area_left(&self, idx: usize) -> bool {
        self.areas.get(idx).is_some_and(|a| a.occur_max.is_none_or(|m| self.uses.get(idx).is_some_and(|u| *u < m)))
    }

    /// Remember an explicit break target for later untargeted pages. A later explicit break
    /// replaces it. An `overflow` target may hide it while that subform is open; it returns
    /// afterwards unless a later explicit break replaced the overflow.
    pub(super) fn select_break_area(&mut self, idx: usize) {
        self.preferred_area = Some(idx);
        self.preferred_epoch = self.preferred_epoch.saturating_add(1);
    }

    /// Start a page for the flow: of the area a break selected while it has pages left, else
    /// the next the page sets give ([`super::pager::Pager`]).
    pub(super) fn new_page(&mut self) -> Result<(), XfaError> {
        let preferred =
            self.preferred_area.filter(|&i| self.areas.get(i).is_some_and(|a| a.occur_max.is_none_or(|m| self.uses.get(i).is_some_and(|u| *u < m))));
        match preferred {
            Some(i) => self.open_area(i),
            None => self.next_pager_page(),
        }
    }

    fn has_content(&self, idx: usize) -> bool {
        self.areas.get(idx).is_some_and(|a| !a.content.is_empty())
    }

    /// Start a page of area `idx`, which a break names; a page of master content only is made
    /// and passed for the next one the page sets give.
    pub(super) fn open_area(&mut self, idx: usize) -> Result<(), XfaError> {
        if self.kept.is_some() {
            return self.exhaust();
        }
        self.pager.enter(idx);
        self.new_page_of(idx)?;
        if self.has_content(idx) { Ok(()) } else { self.next_pager_page() }
    }

    /// Start the next page the page sets give, making and passing those of master content only
    /// (a cover, say) on the way.
    fn next_pager_page(&mut self) -> Result<(), XfaError> {
        if self.kept.is_some() {
            return self.exhaust();
        }
        // Page sets that give only master pages, run after run, give none to flow onto.
        for _ in 0..MAX_MASTER_ONLY_RUN {
            let Some(idx) = self.pager.advance(&self.limits) else { break };
            self.new_page_of(idx)?;
            if self.has_content(idx) {
                return Ok(());
            }
        }
        self.exhaust()
    }

    /// The page sets have no page left: keep the pages made so far, say the rest is left out, and
    /// lay it out on one scratch page, dropped at the end. With no page at all yet, the last area
    /// serves.
    fn exhaust(&mut self) -> Result<(), XfaError> {
        let last = self.areas.len().saturating_sub(1);
        if self.pages.is_empty() {
            return self.new_page_of(last);
        }
        match self.kept {
            None => {
                self.warn_once("the form's page sets have no more pages to give; the content that doesn't fit the pages they give is left out");
                self.kept = Some((self.pages.len(), self.fields));
            }
            Some((kept, _)) if self.pages.len() > kept => {
                if let Some(old) = self.pages.pop() {
                    self.items = self.items.saturating_sub(old.items.len());
                }
            }
            Some(_) => {}
        }
        let scratch =
            self.cur.as_ref().map(|c| c.area).filter(|&i| self.has_content(i)).or_else(|| (0..self.areas.len()).find(|&i| self.has_content(i)));
        self.new_page_of(scratch.unwrap_or(last))
    }

    /// Replace the current page when nothing from the flow has been placed on it yet and a
    /// subform's `breakBefore` targets a different `pageArea` `idx`, entering its content area
    /// `content` before the open subforms take their top margins there, then laying the break's
    /// incoming leader or trailer.
    pub(super) fn switch_empty_page(&mut self, idx: usize, content: usize) -> Result<(), XfaError> {
        if let Some(c) = &self.cur
            && let Some(u) = self.uses.get_mut(c.area)
        {
            *u = u.saturating_sub(1);
        }
        self.pager.undo();
        if let Some(old) = self.pages.pop() {
            self.items = self.items.saturating_sub(old.items.len());
            let text = old.items.iter().fold(0usize, |n, item| match item {
                Item::Widget(w) => n.saturating_add(widget_text_bytes(w)),
                _ => n,
            });
            self.text_bytes = self.text_bytes.saturating_sub(text);
        }
        self.fields = self.page_fields;
        for name in self.page_taken.drain(..) {
            self.taken.remove(&name);
        }
        for (name, previous) in self.page_names.drain() {
            if let Some(count) = previous {
                self.names.insert(name, count);
            } else {
                self.names.remove(&name);
            }
        }
        self.open_area(idx)?;
        if content > 0 {
            self.enter_content(content);
        }
        let (rect, y, _) = self.cursor();
        let mut room = (rect.bottom() - y).max(0.0);
        for i in 0..self.frames.len() {
            let Some(mark) = self.flow_mark() else { break };
            let Some(f) = self.frames.get_mut(i) else { break };
            f.part = mark;
            let top = f.margin.top.max(0.0).min(room);
            room = (room - top).max(0.0);
            self.advance(top);
        }
        // The page left held nothing and is gone, so only the half of a break's leader and
        // trailer that goes on the new page is laid ([`Self::lay_break_extras`]).
        match self.break_extras.take() {
            Some(e) => self.lay_break_extras(&e, false),
            None => Ok(()),
        }
    }

    /// Once the body has been laid out, give the page area it ended on, then each one after it
    /// in the current run of the page sets, the pages short of its `occur min`, in
    /// document order (XFA 3.3 p. 301). Nothing is added once the page sets ran out.
    pub(super) fn satisfy_page_area_minimums(&mut self) -> Result<(), XfaError> {
        if self.kept.is_some() {
            return Ok(());
        }
        let min = |l: &Self, idx: usize| l.areas.get(idx).map_or(0, |a| a.occur_min);
        let mut owed = Vec::new();
        match self.options.page_minimums {
            PageMinimums::RestOfRun => {
                if let Some((idx, used)) = self.pager.current() {
                    owed.push((idx, min(self, idx).saturating_sub(used)));
                }
                for idx in self.pager.rest_of_pass() {
                    owed.push((idx, min(self, idx)));
                }
            }
            PageMinimums::EveryArea => {
                for idx in 0..self.areas.len() {
                    owed.push((idx, min(self, idx).saturating_sub(self.uses.get(idx).copied().unwrap_or(0))));
                }
            }
        }
        // No more than a run allows: `occur` parsing raises a max below its min to the min.
        for (idx, n) in owed {
            for _ in 0..n {
                self.new_page_of(idx)?;
            }
        }
        Ok(())
    }

    /// Start a page from page area `idx`.
    fn new_page_of(&mut self, idx: usize) -> Result<(), XfaError> {
        let old_area = self.cur.as_ref().map_or_else(|| self.cursor().0, |c| c.rect);
        if self.pages.len() >= MAX_PAGES {
            return Err(XfaError::TooLarge(format!("the form lays out to more than {MAX_PAGES} pages")));
        }
        let areas = Rc::clone(&self.areas);
        let Some(area) = areas.get(idx) else {
            return Err(XfaError::Malformed("the template has no page area".into()));
        };
        if let Some(u) = self.uses.get_mut(idx) {
            *u += 1;
        }
        self.pages.push(Page { width: area.width, height: area.height, items: Vec::new(), area: area.name.clone() });
        let content = area.content.first().copied().unwrap_or(Rect::new(0.0, 0.0, area.width, area.height));
        self.cur = Some(Cursor { area: idx, content: 0, rect: content, y: content.y, placed: false });
        self.refresh_frame_widths(old_area);
        self.page_fields = self.fields;
        self.page_names.clear();
        self.page_taken.clear();
        // Master page content: positioned draws and fields. The page area's own SOM index counts
        // the pages made from it, so a field repeated on each page (a page number, an office-use
        // box) has a path of its own per page rather than every page sharing `[0]`.
        let instance = self.uses.get(idx).map_or(0, |u| u.saturating_sub(1));
        let ctx =
            Ctx { font: Font::default(), para: Para::default(), som: area.name.clone().map(|n| format!("{n}[{instance}]")).unwrap_or_default() };
        let page_rect = Rect::new(0.0, 0.0, area.width, area.height);
        // What scripts set on this page's master content (a button hidden on this page only) goes
        // on a copy of it for this page; other pages keep the template's.
        let prefix = format!("{}.", ctx.som);
        let copy =
            self.overrides.filter(|ov| !ctx.som.is_empty() && ov.presence.keys().chain(ov.access.keys()).any(|k| k.starts_with(&prefix))).map(|ov| {
                let mut copy = area.items.clone();
                crate::script::apply_overrides_to(&mut copy, &ctx.som, ov, 1);
                let copy = Rc::new(copy);
                self.master_copies.push(Rc::clone(&copy));
                copy
            });
        let items: &[Node] = copy.as_deref().map_or(&area.items, Vec::as_slice);
        let sibs = SomIndices::of(items);
        // The master page's own objects: shown where they say, whatever the body was drawing
        // when it needed this page.
        let body = std::mem::replace(&mut self.views, Views::ALL);
        let drawn = items.iter().enumerate().try_for_each(|(i, item)| self.draw_positioned_child(item, page_rect, &ctx, 1, sibs.at(i)));
        self.views = body;
        drawn
    }

    /// Move to the next content area, or the next page.
    pub(super) fn next_area(&mut self) -> Result<(), XfaError> {
        let next = self.cur.as_ref().map(|c| c.content.saturating_add(1));
        if next.is_some_and(|i| self.enter_content(i)) {
            return Ok(());
        }
        self.new_page()
    }

    /// Move to content area `i` of the current page, from its top; `false` when the page has no
    /// such area.
    pub(super) fn enter_content(&mut self, i: usize) -> bool {
        let Some(c) = &self.cur else { return false };
        let Some(next) = self.areas.get(c.area).and_then(|a| a.content.get(i)).copied() else { return false };
        let old_area = c.rect;
        self.cur = Some(Cursor { area: c.area, content: i, rect: next, y: next.y, placed: false });
        self.refresh_frame_widths(old_area);
        true
    }

    /// Refresh outer frames before their children, preserving each parent's available width
    /// and margins. A fixed-width frame keeps its position. Raw area moves (a split block) keep
    /// their existing lost-border bookkeeping.
    fn refresh_frame_widths(&mut self, old_area: Rect) {
        let area = self.cursor().0;
        if area == old_area {
            return;
        }
        let mut available = (area.x, area.w);
        for frame in &mut self.frames {
            frame.fit_width(available);
            available = frame.inner_width();
        }
    }

    /// The current content area, how far down it the flow is, and whether anything has been
    /// placed in it; before the first page, an empty letter-size page from its top.
    pub(super) fn cursor(&self) -> (Rect, f64, bool) {
        match &self.cur {
            Some(c) => {
                // Room kept for the next overflow's trailers, unless they would take it all.
                let mut rect = c.rect;
                let reserve = self.trailer_reserve();
                if reserve > 0.0 && reserve < rect.h {
                    rect.h -= reserve;
                }
                (rect, c.y, c.placed)
            }
            None => (super::no_page_rect(), 0.0, false),
        }
    }

    /// Where the flow is now ([`FlowMark`]); `None` before the first page.
    pub(super) fn flow_mark(&self) -> Option<FlowMark> {
        let c = self.cur.as_ref()?;
        Some(FlowMark { page: self.pages.len(), area: c.area, content: c.content, y: c.y, items: self.pages.last().map_or(0, |p| p.items.len()) })
    }

    /// Whether the flow is still in the content area `m` was taken in.
    pub(super) fn on_area(&self, m: &FlowMark) -> bool {
        self.pages.len() == m.page && self.cur.as_ref().is_some_and(|c| c.area == m.area && c.content == m.content)
    }

    /// Whether page `page` (an index) got anything from item `at` on.
    pub(super) fn has_items_from(&self, page: usize, at: usize) -> bool {
        self.pages.get(page).is_some_and(|p| p.items.len() > at)
    }

    /// Break the flowed subforms being laid out ([`Self::frames`]) across content areas, as
    /// another viewer breaks such a section on a synthetic form: each one's part here ends after
    /// its content and its bottom margin (the innermost first, each inside the next), the flow
    /// moves to the next content area, and each starts a new part there after its top margin
    /// (the outermost first). The top margins take only what the `need` points of what comes next
    /// leave of the new area: a child that fits a fresh area but not after the margins would
    /// otherwise run past its bottom, out of its border. `to_page` moves to a new page instead (a
    /// child's own page break), which breaks the subforms around it the same way.
    /// A break this way that is not a page break is an overflow: it lays out the overflow
    /// trailers and leaders ([`Self::lay_overflow`]).
    pub(super) fn break_frames(&mut self, need: f64, to_page: bool) -> Result<(), XfaError> {
        if to_page {
            return self.break_frames_to(need, true, None);
        }
        self.break_frames_as(need, Dest::Next, true)
    }

    pub(super) fn break_frames_to(&mut self, need: f64, to_page: bool, target_area: Option<usize>) -> Result<(), XfaError> {
        let dest = match target_area {
            Some(idx) => Dest::PageOf(idx),
            None if to_page => Dest::Page,
            None => Dest::Next,
        };
        self.break_frames_into(need, dest)
    }

    /// [`Self::break_frames`] to `dest`, an explicit break, with the leader and trailer it has
    /// ([`Self::ready_break_extras`]).
    pub(super) fn break_frames_into(&mut self, need: f64, dest: Dest) -> Result<(), XfaError> {
        self.break_frames_as(need, dest, false)
    }

    /// [`Self::break_frames_into`]; `overflow`: the content did not fit.
    fn break_frames_as(&mut self, need: f64, dest: Dest, overflow: bool) -> Result<(), XfaError> {
        let reserving = std::mem::replace(&mut self.reserving, false);
        let extras = self.break_extras.take();
        let broke = self.break_frames_round(need, dest, overflow, extras.as_ref());
        self.reserving = reserving;
        broke
    }

    /// [`Self::break_frames_as`] with the trailers laid out before the move and the leaders after.
    fn break_frames_round(&mut self, need: f64, dest: Dest, overflow: bool, extras: Option<&BreakExtras<'_>>) -> Result<(), XfaError> {
        let cut = if overflow { self.overflow_cut() } else { None };
        match extras {
            Some(e) => self.lay_break_extras(e, true)?,
            None => self.lay_overflow(false, cut)?,
        }
        let (rect, mut y, _) = self.cursor();
        let page = self.pages.len().saturating_sub(1);
        let here: Vec<bool> = self.frames.iter().map(|f| self.on_area(&f.part)).collect();
        let filled: Vec<bool> = self.frames.iter().map(|f| f.held || self.has_items_from(page, f.part.items)).collect();
        for ((f, here), filled) in self.frames.iter_mut().zip(here).zip(filled).rev() {
            y = (y + f.margin.bottom).min(rect.bottom());
            if !here {
                f.lost = true;
            } else if filled && y - f.part.y >= 0.01 {
                f.parts.push((page, f.part.items, Rect::new(f.x, f.part.y, f.w, y - f.part.y)));
            }
        }
        self.move_to(dest)?;
        let (rect, y, _) = self.cursor();
        let mut room = (rect.bottom() - y - need).max(0.0);
        for i in 0..self.frames.len() {
            let Some(mark) = self.flow_mark() else { break };
            let Some(f) = self.frames.get_mut(i) else { break };
            f.part = mark;
            f.held = false;
            // `max` before `min`: a NaN margin counts as none and leaves `room` a number.
            let top = f.margin.top.max(0.0).min(room);
            room = (room - top).max(0.0);
            self.advance(top);
        }
        match extras {
            Some(e) => self.lay_break_extras(e, false),
            None => self.lay_overflow(true, cut),
        }
    }

    /// Move the flow to `dest`, leaving frames as they are.
    pub(super) fn move_to(&mut self, dest: Dest) -> Result<(), XfaError> {
        match dest {
            Dest::Next => self.next_area(),
            Dest::Page => self.new_page(),
            Dest::PageOf(idx) => self.open_area(idx),
            Dest::Content(idx, i) => {
                let later_here = self.cur.as_ref().is_some_and(|c| c.area == idx && i > c.content);
                if !(later_here && self.enter_content(i)) {
                    self.open_area(idx)?;
                    // A page area's first content area is where a new page starts already.
                    if i > 0 {
                        self.enter_content(i);
                    }
                }
                Ok(())
            }
        }
    }

    /// The bottom margins of the flowed subforms being laid out, which a break leaves below their
    /// content ([`Self::break_frames`]).
    pub(super) fn frames_bottom(&self) -> f64 {
        // `max` first: a NaN margin counts as none.
        self.frames.iter().map(|f| f.margin.bottom.max(0.0)).sum()
    }

    /// Close flowed subform `f` once its content is placed: its last part ends where the flow
    /// is, and its border (edges and fill) is drawn round each part, closed on every side, under
    /// that part's content. One holding something that didn't fit its content area ([`Frame::lost`])
    /// is drawn without its border, and the layout says so.
    pub(super) fn finish_frame(&mut self, mut f: Frame) -> Result<(), XfaError> {
        let Some(b) = f.border.take() else { return Ok(()) };
        if b.fill().is_none() && b.visible_edges() == [false; 4] {
            return Ok(());
        }
        let (area, end, _) = self.cursor();
        // The bottom margin stays in the content area, as at a break; content that itself ran
        // past it has already cost the section its border ([`Self::overflowed`]).
        let end = end.min(area.bottom()).max(end - f.margin.bottom);
        let page = self.pages.len().saturating_sub(1);
        if !self.on_area(&f.part) {
            f.lost = true;
        } else if (f.held || self.has_items_from(page, f.part.items)) && end - f.part.y >= 0.01 {
            f.parts.push((page, f.part.items, Rect::new(f.x, f.part.y, f.w, end - f.part.y)));
        }
        if f.lost {
            self.warn_once("a bordered section holding an item that doesn't fit on its page is drawn without its border");
            return Ok(());
        }
        // The last part first: a part's place on its page stays where it was found.
        for (page, at, rect) in f.parts.into_iter().rev() {
            self.insert_border(&b, rect, page, at)?;
        }
        Ok(())
    }

    /// Draw border `b` round `rect` on page `page` (an index), under what that page got from item
    /// `at` on.
    pub(super) fn insert_border(&mut self, b: &Border, rect: Rect, page: usize, at: usize) -> Result<(), XfaError> {
        let before = self.pages.last().map_or(0, |p| p.items.len());
        self.draw_border(b, rect)?;
        let drawn: Vec<Item> = match self.pages.last_mut() {
            Some(p) => {
                let from = before.min(p.items.len());
                p.items.drain(from..).collect()
            }
            None => return Ok(()),
        };
        if let Some(target) = self.pages.get_mut(page) {
            let at = at.min(target.items.len());
            target.items.splice(at..at, drawn);
        }
        Ok(())
    }

    /// Move the cursor down (margins and spacing: the area still counts as empty).
    pub(super) fn advance(&mut self, dy: f64) {
        if let Some(c) = &mut self.cur {
            c.y += dy.max(0.0);
        }
    }

    /// Move past something that was placed.
    pub(super) fn place(&mut self, dy: f64) {
        if let Some(c) = &mut self.cur {
            c.y += dy.max(0.0);
            c.placed = true;
        }
        let (_, y, _) = self.cursor();
        self.overflowed(y);
    }

    /// Something was placed down to `bottom`: past the content area's bottom, the flowed subforms
    /// it is inside can't hold it in a part, and are drawn without their border.
    pub(super) fn overflowed(&mut self, bottom: f64) {
        let (rect, _, _) = self.cursor();
        if bottom > rect.bottom() + 0.01 {
            for f in &mut self.frames {
                f.lost = true;
            }
        }
    }

    /// Make room for `h`, with `after` more drawn before it should it move (a table's overflow
    /// leader): stay, or move to the next content area / page. Returns whether a break happened.
    /// Something that fits a fresh area breaks the flowed subforms it is in with it
    /// ([`Self::break_frames`]), a table's rows included; one taller than an area just moves on,
    /// and those subforms are drawn without their border ([`Self::finish_frame`]).
    pub(super) fn make_room(&mut self, h: f64, after: f64) -> Result<bool, XfaError> {
        let (rect, y, placed) = self.cursor();
        if y + h <= rect.bottom() + 0.01 || !placed {
            return Ok(false);
        }
        if h <= rect.h + 0.01 {
            self.break_frames(h + after, false)?;
        } else {
            self.next_area()?;
        }
        Ok(true)
    }
}
