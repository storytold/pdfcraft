use craft::behavior::kurbo::{Point, Rect};
use craft::behavior::{MoveMods, NavMove};
use craft::pages::Fit;
use craft::pages::ui::view::GoTo;

use super::{DestView, DocInfo, DocView, pos2};

/// Screen points a page edge may show above the window's top and still be a rounding sliver, not
/// what the reader is looking at.
const SLIVER: f32 = 1.0;

/// A page-space point from page fractions and the displayed page size in points, with a missing
/// coordinate as NaN, which the page view reads as "keep that axis's offset"
/// (`PageViewState::go_to_point`).
fn point_of([fx, fy]: [Option<f32>; 2], (dw, dh): (f32, f32)) -> Point {
    Point::new(fx.map_or(f64::NAN, |f| f64::from(f * dw)), fy.map_or(f64::NAN, |f| f64::from(f * dh)))
}

/// The page's size in points as the view shows it: the view's quarter turns swap its sides.
fn displayed(p: &pdfcraft_render::PageInfo, rotation: u16) -> (f32, f32) {
    if rotation % 180 == 90 { (p.height, p.width) } else { (p.width, p.height) }
}

/// Aligns a companion place list to a public `back`/`forward` stack after external mutation.
fn align_places(stack: &[usize], places: &mut Vec<Option<GoTo>>) {
    if places.len() != stack.len() {
        places.clear();
        places.resize(stack.len(), None);
    }
}

impl DocView {
    /// Where a bookmark made now should go: the page and the `/XYZ` position `[left, top]` in user
    /// space. With text selected it is the corner of the selection that shows at its top-left
    /// (its page, both coordinates); otherwise the top of the window (the page showing there, and
    /// only the position along the window's vertical, so the reader's other scroll position and
    /// zoom are kept). `None` before the first frame has laid pages out, when the bookmark just
    /// goes to the current page.
    pub(crate) fn bookmark_position(&self, info: &DocInfo) -> Option<(usize, [Option<f32>; 2])> {
        // The page grid moves the viewport without refreshing where the pages are on screen, so
        // there is no position to read: the bookmark goes to the current page.
        if self.organize {
            return None;
        }
        // Across pages, the corner is on the selection's first page.
        // The page's text at view rotation 0: the bounds below are in view space, which View ▸ Rotate View leaves unturned.
        let upright = self.session.doc_texts(0, &self.page_sizes);
        if let Some(sel) = self.session.text.selection
            && let first = *sel.pages().start()
            && let Some(source) = upright.app(first)
            && let Some(p) = info.pages.get(first)
        {
            // The selection's bounds in view space, which View ▸ Rotate View leaves unturned: the
            // corner at the screen's top-left is a different one for each quarter turn.
            let [x0, y0, x1, y1] =
                sel.rects_on(first, source).iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, r| {
                    [b[0].min(r.x0), b[1].min(r.y0), b[2].max(r.x1), b[3].max(r.y1)]
                });
            let (x, y) = match self.view.rotation {
                90 => (x0, y1),
                180 => (x1, y1),
                270 => (x1, y0),
                _ => (x0, y0),
            };
            if x.is_finite() && y.is_finite() {
                return Some((first, p.xyz_for_view(Some(x as f32), Some(y as f32))));
            }
        }
        // The page showing at the window's top edge: one that crosses it (the first, in a spread
        // of pages of different heights, whose shorter page can start below it), else the
        // nearest one below.
        let top = self.viewport_rect().top();
        let xforms = self.page_xforms();
        // A page showing less than a sliver is rounding, not what the reader is looking at: a jump
        // to the next page leaves the previous one's bottom edge within a pixel of the top (or,
        // when `PageView`'s top margin exceeds its page gap, peeking into that top margin). Such a
        // sliver still counts when nothing else shows (the last page at the very end).
        let peek = self.spacing.as_ref().map_or(0.0, |s| (s.margin - s.gap).max(0.0) as f32);
        let pick = |slack: f32| {
            let showing = || xforms.iter().filter(move |(_, xf)| xf.rect.bottom() > top + slack);
            showing()
                .filter(|(_, xf)| xf.rect.top() <= top)
                .min_by_key(|(p, _)| *p)
                .or_else(|| showing().min_by(|a, b| a.1.rect.top().total_cmp(&b.1.rect.top()).then(a.0.cmp(&b.0))))
        };
        let (page, xf) = pick(peek + SLIVER).or_else(|| pick(SLIVER)).or_else(|| pick(0.0))?;
        let p = info.pages.get(*page)?;
        // Above the page (in the gap before it) is the page's own top. The window's vertical is
        // the view's y, or its x when the view is turned a quarter.
        let (x, y) = xf.screen_to_view(pos2(xf.rect.center().x, top.max(xf.rect.top())));
        let at = if xf.rot.is_multiple_of(180) {
            p.xyz_for_view(None, Some(y.clamp(0.0, p.height)))
        } else {
            p.xyz_for_view(Some(x.clamp(0.0, p.width)), None)
        };
        Some((*page, at))
    }

    /// Captures the reader's current place on `page` for Previous view / Next view (#6848).
    ///
    /// Preserves any pending [`GoTo`] targeting `page` (so unrendered `/XYZ`, `/FitR`, or `reveal_rect`
    /// jumps keep their exact destination across view-history hops even if zoom changes), otherwise
    /// computes the signed `GoTo::Top` scroll fraction from the last laid-out placement without
    /// clamping finite values outside `-1..=1`.
    fn current_history_place(&self, page: usize) -> GoTo {
        if let Some(gt) = self.view.go_to
            && gt.page() == page
        {
            return match gt {
                GoTo::Top { page, fraction } => GoTo::Top { page, fraction: if fraction.is_finite() { fraction } else { 0.0 } },
                other => other,
            };
        }
        if self.viewport.is_positive()
            && let Some(placed) = self.session.placed.iter().find(|p| p.page == page)
        {
            let band_h = placed.band.1 - placed.band.0;
            let (start, h) = if band_h > 0.0 { (placed.rect.top() + placed.band.0, band_h) } else { (placed.rect.top(), placed.rect.height()) };
            if h > 0.0 {
                let gap = self.spacing.as_ref().map_or(0.0, |s| s.gap as f32);
                let frac = f64::from(self.viewport.top() + gap - start) / f64::from(h);
                if frac.is_finite() {
                    return GoTo::Top { page, fraction: frac };
                }
            }
        }
        GoTo::Top { page, fraction: 0.0 }
    }

    /// Records `from` as the place the reader leaves, for Previous view / Next view.
    fn remember_place(&mut self, from: usize) {
        let place = self.current_history_place(from);
        align_places(&self.back, &mut self.back_places);
        if self.back.last() != Some(&from) {
            self.back.push(from);
            self.back_places.push(Some(place));
            let excess = self.back.len().saturating_sub(200);
            if excess > 0 {
                self.back.drain(..excess);
                self.back_places.drain(..excess);
            }
        } else if let Some(last) = self.back_places.last_mut() {
            *last = Some(place);
        }
        self.forward.clear();
        self.forward_places.clear();
    }

    pub fn go_to_page(&mut self, page: usize) {
        let page = page.min(self.page_count.saturating_sub(1));
        self.end_find_following();
        if page != self.view.current {
            self.remember_place(self.view.current);
        }
        self.view.go_to(page);
    }

    /// The end of the document (End): the last page, scrolled to its bottom as far as the view
    /// goes, as browsers and word processors do (#6434). [`go_to_page`](Self::go_to_page) shows a
    /// page's top.
    pub fn go_to_end(&mut self) {
        let last = self.page_count.saturating_sub(1);
        self.go_to_page(last);
        self.view.go_to_fraction(last, 1.0);
    }

    /// Reveal a user-space rectangle without changing zoom, centred where the scroll bounds allow.
    pub(crate) fn reveal_rect(&mut self, page: usize, rect: [f32; 4], info: &DocInfo) {
        let page = page.min(self.page_count.saturating_sub(1));
        self.go_to_page(page);
        let Some(p) = info.pages.get(page) else { return };
        if !rect.iter().all(|v| v.is_finite()) {
            return;
        }
        // Halve before adding so even large finite coordinates cannot overflow the midpoint.
        let x = rect[0] * 0.5 + rect[2] * 0.5;
        let y = rect[1] * 0.5 + rect[3] * 0.5;
        let rotation = self.view.rotation;
        let at = point_of(p.dest_fraction(Some(x), Some(y), rotation), displayed(p, rotation));
        self.view.go_to_point(page, at, (0.5, 0.5));
    }

    /// Go to a destination, a bookmark's or a link's (ISO 32000-2 §12.3.2.2): its page, scrolled
    /// and zoomed as `dest` asks, as Acrobat does. `/XYZ` puts (left, top) at the window's
    /// top-left at its zoom (null or 0 keeps the zoom); `/Fit`, `/FitH` and `/FitV` switch to fit
    /// page, width and height with `top` or `left` at the window's edge; `/FitR` zooms so the
    /// rectangle fits, centred. The `B` (content box) forms are read as the page. A null `/XYZ`
    /// coordinate keeps the reader's place in user space, as Acrobat does: the coordinate at the
    /// window's top-left now is the one put there on the new page. A point past the end of the
    /// document scrolls as far as it can.
    pub fn go_to_dest(&mut self, page: usize, dest: DestView, info: &DocInfo) {
        let kept = match dest {
            DestView::Xyz { left, top, .. } if left.is_none() || top.is_none() => self.place_at_corner(info),
            _ => None,
        };
        let dest = match (dest, kept) {
            (DestView::Xyz { left, top, zoom }, Some([x, y])) => DestView::Xyz { left: left.or(Some(x)), top: top.or(Some(y)), zoom },
            (dest, _) => dest,
        };
        let page = page.min(self.page_count.saturating_sub(1));
        self.go_to_page(page);
        let Some(p) = info.pages.get(page) else { return };
        let rotation = self.view.rotation;
        let size = displayed(p, rotation);
        let fractions = |x: Option<f32>, y: Option<f32>| p.dest_fraction(x, y, rotation);
        let at = match dest {
            DestView::Top => return,
            DestView::Xyz { left, top, zoom } => {
                if let Some(z) = zoom {
                    // The page view's pass clamps the written zoom (`ZOOM_RANGE`).
                    self.view.zoom = f64::from(z);
                    self.view.fit = Fit::None;
                }
                fractions(left, top)
            }
            DestView::Fit => {
                self.view.fit = Fit::Page;
                return;
            }
            DestView::FitH { top } => {
                self.view.fit = Fit::Width;
                fractions(None, top)
            }
            DestView::FitV { left } => {
                self.view.fit = Fit::Height;
                fractions(left, None)
            }
            DestView::FitR { rect } => {
                let ([Some(ax), Some(ay)], [Some(bx), Some(by)]) = (fractions(Some(rect[0]), Some(rect[3])), fractions(Some(rect[2]), Some(rect[1])))
                else {
                    return;
                };
                // The rectangle as displayed, in page points (it can be turned a quarter).
                let (dw, dh) = size;
                let (w, h) = ((ax - bx).abs() * dw, (ay - by).abs() * dh);
                if w >= 1.0 && h >= 1.0 {
                    let rect =
                        Rect::new(f64::from(ax.min(bx) * dw), f64::from(ay.min(by) * dh), f64::from(ax.max(bx) * dw), f64::from(ay.max(by) * dh));
                    self.view.go_to = Some(GoTo::Rect { page, rect, margin: 0.0 });
                }
                return;
            }
        };
        if at.iter().any(Option::is_some) {
            // The pass places the point at the viewport's start corner beside the page gutter.
            self.view.go_to = Some(GoTo::Corner { page, at: point_of(at, size) });
        }
    }

    /// The user-space point of the current page at the window's top-left as far as pages go (past
    /// the side gutter) in the last pass, if that page was drawn.
    fn place_at_corner(&self, info: &DocInfo) -> Option<[f32; 2]> {
        let page = self.view.current;
        let xf = self.page_xform(page)?;
        let side = self.spacing.as_ref().map_or(0.0, |spacing| spacing.side as f32);
        let (vx, vy) = xf.screen_to_view(self.viewport_rect().min + egui::vec2(side, 0.0));
        let u = info.pages.get(page)?.view_to_user(vx, vy);
        Some([u[0], u[1]])
    }

    /// Whether the window's Escape closes the find bar: a search on the page, outside full screen
    /// one shown in the Search panel too. Full screen hides the panel and keeps its search for when
    /// the panel is back, so that Escape leaves full screen instead (#5302).
    pub fn escape_closes_find(&self) -> bool {
        self.find.as_ref().is_some_and(|f| !(f.in_panel && self.presenting()))
    }

    /// Next page (`true`) or previous page. In two-page view this moves a whole spread: the other
    /// page of the spread is already on screen, so stepping to it wouldn't move the view (#70).
    pub fn step_page(&mut self, forward: bool) {
        let before = self.view.current;
        // The page view turns in its next pass, so nothing here can see whether the step moved;
        // asking where there is no page to turn to is not a step.
        let can_turn = if forward { before.saturating_add(1) < self.page_count } else { before > 0 };
        if !can_turn {
            return;
        }
        self.end_find_following();
        self.remember_place(before);
        self.view.step(forward);
    }

    /// What an arrow does to the view while a link holds the focus, as it does with the page focused: Up and Down
    /// scroll a key line, and turn the page at the edge of a view that shows one page at a time; Left and Right
    /// scroll sideways while the page has more to show that way, else turn; with Ctrl (Cmd) they turn at once. Shift,
    /// Alt and Ctrl with Up or Down do nothing.
    pub(crate) fn link_arrow(&mut self, step: NavMove, mods: MoveMods, line: f32) {
        const EDGE: f32 = 0.5;
        if mods.extend || mods.fine {
            return;
        }
        let view = self.viewport_rect();
        let Some(row) = self.current_row() else { return };
        let line = f64::from(line);
        match step {
            NavMove::Up | NavMove::Down if !mods.lead => {
                let forward = step == NavMove::Down;
                let at_edge = if forward { row.max.y <= view.max.y + EDGE } else { row.min.y >= view.min.y - EDGE };
                if !self.view.continuous && at_edge {
                    self.step_page(forward);
                } else {
                    self.view.offset.1 += if forward { line } else { -line };
                }
            }
            NavMove::Back | NavMove::Forward => self.side_arrow(step == NavMove::Forward, mods.lead, row, line),
            _ => {}
        }
    }

    /// Left (`right` false) or Right: scroll a key line that way while the current row has more to show there, else
    /// turn the way the pages run: in right-to-left two-page view ([`Self::reads_right_to_left`], #2339) the next
    /// spread is to the left, so Left turns forward. With `lead` (Ctrl, Cmd) it is Next page (Right) or Previous page
    /// at once, in document order. `row` is the current row on screen.
    fn side_arrow(&mut self, right: bool, lead: bool, row: egui::Rect, line: f64) {
        if lead {
            self.step_page(right);
        } else if row_at_side_edge(row, self.viewport_rect(), right) {
            self.step_page(right != self.reads_right_to_left());
        } else {
            self.view.offset.0 += if right { line } else { -line };
        }
    }

    /// A plain Left or Right arrow (`right`) on the pages of a right-to-left two-page view, which the page tool took
    /// from the page view so the turn follows the pages (#2339); `viewport` is this pass's. As the page view's own
    /// arrows: a key line sideways while the current row has more to show that way, else a turn, with no Previous
    /// view entry; Left turns forward. The reader's own move ends following a search, as the page view's keys do.
    pub(crate) fn spread_arrow(&mut self, right: bool, line: f32, viewport: egui::Rect) {
        let Some(row) = self.current_row() else { return };
        self.end_find_following();
        if !row_at_side_edge(row, viewport, right) {
            self.view.offset.0 += if right { f64::from(line) } else { -f64::from(line) };
            return;
        }
        let forward = !right;
        let before = self.view.current;
        let can_turn = if forward { before.saturating_add(1) < self.page_count } else { before > 0 };
        if can_turn {
            self.view.step(forward);
            self.spread_turn = Some((before, right));
        }
    }

    /// After the pass that turned for [`Self::spread_arrow`], whose `layout` (screen points from the content's
    /// top-left), `side` gutter and `viewport_width` the next pass draws the turned row with: a row wider than the
    /// view starts at the edge the reader comes from, the right edge going forward with Left, the left edge going back
    /// with Right, so the next arrow scrolls across it rather than turning again, as the page view does with its own
    /// arrows.
    pub(crate) fn land_spread_arrow_turn(&mut self, layout: &craft::pages::layout::PagedLayout, side: f64, viewport_width: f32) {
        let Some((before, right)) = self.spread_turn.take() else { return };
        let current = self.view.current;
        let Some(page) = layout.rects.get(current).filter(|_| current != before) else { return };
        let row = layout.rects.iter().filter(|r| r.y0 < page.y1 && r.y1 > page.y0).fold(*page, |row, r| row.union(*r));
        let width = f64::from(viewport_width);
        if row.width() + 2.0 * side > width {
            let x = if right { row.x0 - side } else { row.x1 + side - width };
            if x.is_finite() {
                self.view.offset.0 = x;
            }
        }
    }

    /// The row the current page is in on screen: the pages that share its height, a spread's two pages.
    fn current_row(&self) -> Option<egui::Rect> {
        let page = self.page_screen_rect(self.view.current)?;
        Some(self.session.placed.iter().filter(|p| p.rect.min.y < page.max.y && p.rect.max.y > page.min.y).fold(page, |row, p| row.union(p.rect)))
    }

    /// Page-editor focus and drafts belong to a document, even while another tab is active.
    pub(crate) fn page_input_id(&self) -> egui::Id {
        egui::Id::unique(("page-input", self.id.0))
    }

    /// The idle page box and unchanged-input lookup share the same label fallback.
    pub(crate) fn current_page_label(&self, label: Option<&str>) -> String {
        label.filter(|l| !l.is_empty()).map(str::to_owned).unwrap_or_else(|| (self.view.current + 1).to_string())
    }

    /// Retain the current page when `typed` exactly matches its displayed label, even if
    /// another page has that label. Otherwise resolve a trimmed label (case-insensitive),
    /// then a position in parentheses ("(3)", as print ranges take it), then a physical page
    /// number; a number past the last page goes to the last, and zero or less to the first, as other
    /// viewers do. `false` when it names no page.
    pub fn go_to_typed(&mut self, typed: &str, labels: &[String]) -> bool {
        // Compare the displayed value before trimming: a label may itself contain spaces.
        // Repeated labels occur in restarted sections and prefix-only ranges.
        let current = self.view.current;
        if current < self.page_count && self.current_page_label(labels.get(current).map(String::as_str)) == typed {
            return true;
        }
        match resolve_typed(typed, labels, self.page_count) {
            Typed::Page(p) => {
                self.go_to_page(p);
                true
            }
            Typed::Unknown => false,
        }
    }

    /// View ▸ Page navigation ▸ Previous view (`false`) / Next view (`true`).
    pub fn view_history(&mut self, forward: bool) -> bool {
        let has_target = if forward { !self.forward.is_empty() } else { !self.back.is_empty() };
        if !has_target {
            return false;
        }
        self.end_find_following();
        let leave = self.current_history_place(self.view.current);
        let (from, to, from_places, to_places) = if forward {
            (&mut self.forward, &mut self.back, &mut self.forward_places, &mut self.back_places)
        } else {
            (&mut self.back, &mut self.forward, &mut self.back_places, &mut self.forward_places)
        };
        align_places(from, from_places);
        align_places(to, to_places);
        let Some(page) = from.pop() else { return false };
        let target_place = from_places.pop().flatten();
        to.push(self.view.current);
        to_places.push(Some(leave));
        let clamped = page.min(self.page_count.saturating_sub(1));
        let restored = target_place.filter(|g| g.page() == clamped).unwrap_or(GoTo::Top { page: clamped, fraction: 0.0 });
        self.view.current = clamped;
        self.view.go_to = Some(restored);
        true
    }
}

/// What the page box's text names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// A 0-based page inside the document.
    Page(usize),
    /// Not a label and not a number.
    Unknown,
}

/// Resolve box text against the page `labels` of a document of `count` pages: a label
/// (case-insensitive), a position in parentheses ("(3)"), then a physical page number. A number
/// past the end names the last page and zero or a negative number the first.
pub(crate) fn resolve_typed(typed: &str, labels: &[String], count: usize) -> Typed {
    if count == 0 {
        return Typed::Unknown;
    }
    let t = typed.trim();
    if let Some(p) = labels.iter().position(|l| !l.is_empty() && l.eq_ignore_ascii_case(t)) {
        return if p < count { Typed::Page(p) } else { Typed::Unknown };
    }
    let number = pdfcraft_engine::print::position(t).or_else(|| {
        // A position in parentheses that `position` could not parse is one too long for a `usize`.
        let (negative, digits) = match t.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            Some(inner) => (false, inner.trim()),
            None => t.strip_prefix('-').map_or((false, t.strip_prefix('+').unwrap_or(t)), |d| (true, d)),
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // Digits too long for a `usize` are still a number past the end.
        Some(if negative { 0 } else { digits.parse().unwrap_or(usize::MAX) })
    });
    number.map_or(Typed::Unknown, |n| Typed::Page(n.clamp(1, count) - 1))
}

/// Whether `row` on screen shows its edge to the right (`right`) or left in `view`: an arrow that way turns.
fn row_at_side_edge(row: egui::Rect, view: egui::Rect, right: bool) -> bool {
    const EDGE: f32 = 0.5;
    if right { row.max.x <= view.max.x + EDGE } else { row.min.x >= view.min.x - EDGE }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn numbers_past_the_ends_are_clamped() {
        let none = labels(&["", "", "", ""]);
        assert_eq!(resolve_typed("2", &none, 4), Typed::Page(1));
        assert_eq!(resolve_typed(" 999 ", &none, 4), Typed::Page(3));
        assert_eq!(resolve_typed("(999)", &none, 4), Typed::Page(3));
        assert_eq!(resolve_typed("99999999999999999999999999", &none, 4), Typed::Page(3));
        assert_eq!(resolve_typed("0", &none, 4), Typed::Page(0));
        assert_eq!(resolve_typed("-3", &none, 4), Typed::Page(0));
        assert_eq!(resolve_typed("(0)", &none, 4), Typed::Page(0));
        assert_eq!(resolve_typed("(99999999999999999999)", &none, 4), Typed::Page(3));
        assert_eq!(resolve_typed("( 99999999999999999999 )", &none, 4), Typed::Page(3));
        assert_eq!(resolve_typed("(-3)", &none, 4), Typed::Unknown);
        assert_eq!(resolve_typed("()", &none, 4), Typed::Unknown);
    }

    #[test]
    fn labels_win_over_numbers_and_unknown_text_names_nothing() {
        let roman = labels(&["i", "ii", "1", "2"]);
        assert_eq!(resolve_typed("II", &roman, 4), Typed::Page(1));
        // The label "2" belongs to the last page, not to the second.
        assert_eq!(resolve_typed("2", &roman, 4), Typed::Page(3));
        assert_eq!(resolve_typed("(2)", &roman, 4), Typed::Page(1));
        assert_eq!(resolve_typed("xx", &roman, 4), Typed::Unknown);
        assert_eq!(resolve_typed("", &roman, 4), Typed::Unknown);
        assert_eq!(resolve_typed("-", &roman, 4), Typed::Unknown);
        assert_eq!(resolve_typed("1", &[], 0), Typed::Unknown);
    }
}
