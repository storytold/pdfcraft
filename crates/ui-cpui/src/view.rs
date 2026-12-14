//! What the viewer shows of a document: the zoom, the turn, the page layout and the scroll
//! position, and where each page lands in the page view.

use pdfcraft_render::PageInfo;

use crate::geometry;

/// The empty space around the pages, in logical pixels.
pub const MARGIN: f32 = 20.0;
/// The space between pages when gaps are shown, in logical pixels.
pub const GAP: f32 = 16.0;
/// The smallest zoom: a twentieth of the page's real size.
pub const MIN_ZOOM: f32 = 0.05;
/// How much one zoom step multiplies (or divides) the zoom.
pub const ZOOM_STEP: f32 = 1.25;

/// How the pages are laid out in the page view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Layout {
    /// One page at a time.
    Single,
    /// Every page, one under the other.
    #[default]
    Continuous,
    /// Two pages side by side.
    TwoUp,
}

/// What decides the zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ZoomMode {
    /// The zoom the user set.
    Custom,
    /// The page fills the width of the view.
    #[default]
    FitWidth,
    /// A whole page fits in the view.
    FitPage,
    /// 100 %: one point is one logical pixel.
    Actual,
}

/// Where a page sits in the page view's content, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Every page's placement and the size of the content that holds them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageLayout {
    pub pages: Vec<Placement>,
    pub width: f32,
    pub height: f32,
}

impl PageLayout {
    pub fn of(&self, page: usize) -> Option<&Placement> {
        self.pages.iter().find(|p| p.page == page)
    }

    /// The pages whose placement touches the band top..bottom of the content.
    pub fn within(&self, top: f32, bottom: f32) -> Vec<usize> {
        self.pages.iter().filter(|p| p.y < bottom && p.y + p.h > top).map(|p| p.page).collect()
    }
}

/// The view state of one document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Logical pixels per point.
    pub zoom: f32,
    pub mode: ZoomMode,
    /// The view turn, in quarter turns clockwise.
    pub turns: u8,
    pub layout: Layout,
    /// Two-page view starts with the cover page alone.
    pub cover: bool,
    pub gaps: bool,
    /// The content coordinates of the top-left corner of the view.
    pub scroll_x: f32,
    pub scroll_y: f32,
    /// The size of the page view, from the last frame.
    pub viewport: (f32, f32),
    /// The page the view is on.
    pub page: usize,
}

impl Default for View {
    fn default() -> View {
        View {
            zoom: 1.0,
            mode: ZoomMode::FitWidth,
            turns: 0,
            layout: Layout::Continuous,
            cover: true,
            gaps: true,
            scroll_x: 0.0,
            scroll_y: 0.0,
            viewport: (0.0, 0.0),
            page: 0,
        }
    }
}

impl View {
    /// The size of a page in points, as the view shows it (turned).
    pub fn page_points(&self, info: &PageInfo) -> (f32, f32) {
        geometry::turned_size(info.width, info.height, self.turns)
    }

    /// The zoom the current mode asks for; Custom keeps the zoom as it is.
    pub fn zoom_for(&self, pages: &[PageInfo]) -> f32 {
        let Some(info) = pages.get(self.page) else { return self.zoom };
        let (w, h) = self.page_points(info);
        if w <= 0.0 || h <= 0.0 || self.viewport.0 < 1.0 || self.viewport.1 < 1.0 {
            return self.zoom;
        }
        let by_width = (self.viewport.0 - 2.0 * MARGIN).max(32.0) / w;
        let by_height = (self.viewport.1 - 2.0 * MARGIN).max(32.0) / h;
        match self.mode {
            ZoomMode::Custom => self.zoom,
            ZoomMode::Actual => 1.0,
            ZoomMode::FitWidth => by_width,
            ZoomMode::FitPage => by_width.min(by_height),
        }
    }

    /// The zoom at which the pool stops enlarging a raster: the page would exceed the renderer's
    /// largest side or pixel count. scale_factor is device pixels per logical pixel.
    pub fn max_zoom(&self, pages: &[PageInfo], scale_factor: f32) -> f32 {
        let Some(info) = pages.get(self.page) else { return 64.0 };
        let (w, h) = self.page_points(info);
        if w <= 0.0 || h <= 0.0 {
            return 64.0;
        }
        let by_side = pdfcraft_render::MAX_SIDE / w.max(h);
        let by_pixels = (pdfcraft_render::MAX_PIXELS / (w * h)).sqrt();
        (by_side.min(by_pixels) / scale_factor.max(0.1)).max(MIN_ZOOM)
    }

    fn gap(&self) -> f32 {
        if self.gaps { GAP } else { 0.0 }
    }

    fn scaled(&self, info: &PageInfo) -> (f32, f32) {
        let (w, h) = self.page_points(info);
        (w * self.zoom, h * self.zoom)
    }

    /// Where every page sits for the current zoom, turn and layout.
    pub fn layout(&self, pages: &[PageInfo]) -> PageLayout {
        match self.layout {
            Layout::Single => self.single(pages),
            Layout::Continuous => self.stack(pages),
            Layout::TwoUp => self.two_up(pages),
        }
    }

    fn single(&self, pages: &[PageInfo]) -> PageLayout {
        let mut out = PageLayout::default();
        let Some(info) = pages.get(self.page) else { return out };
        let (w, h) = self.scaled(info);
        out.width = (w + 2.0 * MARGIN).max(self.viewport.0);
        out.height = h + 2.0 * MARGIN;
        out.pages.push(Placement { page: self.page, x: (out.width - w) / 2.0, y: MARGIN, w, h });
        out
    }

    fn stack(&self, pages: &[PageInfo]) -> PageLayout {
        let gap = self.gap();
        let mut out = PageLayout::default();
        let mut widest = 0.0_f32;
        for info in pages {
            widest = widest.max(self.scaled(info).0);
        }
        out.width = (widest + 2.0 * MARGIN).max(self.viewport.0);
        let mut y = MARGIN;
        for (page, info) in pages.iter().enumerate() {
            let (w, h) = self.scaled(info);
            out.pages.push(Placement { page, x: (out.width - w) / 2.0, y, w, h });
            y += h + gap;
        }
        out.height = if pages.is_empty() { 0.0 } else { y - gap + MARGIN };
        out
    }

    fn two_up(&self, pages: &[PageInfo]) -> PageLayout {
        let gap = self.gap();
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut index = 0;
        while index < pages.len() {
            let mut row = vec![index];
            index += 1;
            if !(rows.is_empty() && self.cover) && index < pages.len() {
                row.push(index);
                index += 1;
            }
            rows.push(row);
        }
        let sizes: Vec<Vec<(f32, f32)>> = rows.iter().map(|row| row.iter().map(|&page| self.scaled(&pages[page])).collect()).collect();
        let row_width = |sizes: &[(f32, f32)]| sizes.iter().map(|s| s.0).sum::<f32>() + gap * (sizes.len() as f32 - 1.0);
        let widest = sizes.iter().map(|row| row_width(row)).fold(0.0, f32::max);
        let mut out = PageLayout { width: (widest + 2.0 * MARGIN).max(self.viewport.0), ..PageLayout::default() };
        let mut y = MARGIN;
        for (row, sizes) in rows.into_iter().zip(sizes) {
            let height = sizes.iter().map(|s| s.1).fold(0.0, f32::max);
            let mut x = (out.width - row_width(&sizes)) / 2.0;
            for (page, (w, h)) in row.into_iter().zip(sizes) {
                out.pages.push(Placement { page, x, y, w, h });
                x += w + gap;
            }
            y += height + gap;
        }
        out.height = if pages.is_empty() { 0.0 } else { y - gap + MARGIN };
        out
    }

    /// Keeps the scroll position inside the content.
    pub fn clamp(&mut self, layout: &PageLayout) {
        let max_x = (layout.width - self.viewport.0).max(0.0);
        let max_y = (layout.height - self.viewport.1).max(0.0);
        self.scroll_x = if self.scroll_x.is_finite() { self.scroll_x.clamp(0.0, max_x) } else { 0.0 };
        self.scroll_y = if self.scroll_y.is_finite() { self.scroll_y.clamp(0.0, max_y) } else { 0.0 };
    }

    /// The page the view is on: the one across the middle of the view, else the nearest.
    pub fn page_in_view(&self, layout: &PageLayout) -> usize {
        let middle = self.scroll_y + self.viewport.1 / 2.0;
        let mut best = (f32::MAX, self.page);
        for placement in &layout.pages {
            let distance = if placement.y <= middle && middle <= placement.y + placement.h {
                0.0
            } else if middle < placement.y {
                placement.y - middle
            } else {
                middle - (placement.y + placement.h)
            };
            if distance < best.0 {
                best = (distance, placement.page);
            }
        }
        best.1
    }

    /// Scrolls so that page is at the top of the view (in the middle, for a single page).
    pub fn show_page(&mut self, layout: &PageLayout, page: usize) {
        let Some(placement) = layout.of(page) else { return };
        self.page = page;
        self.scroll_y = match self.layout {
            Layout::Single => (placement.y + placement.h / 2.0 - self.viewport.1 / 2.0).max(0.0),
            _ => (placement.y - MARGIN).max(0.0),
        };
        self.scroll_x = (placement.x + placement.w / 2.0 - self.viewport.0 / 2.0).max(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(width: f32, height: f32) -> PageInfo {
        PageInfo { width, height, label: String::new(), crop: [0.0, 0.0, width, height], rotation: 0 }
    }

    fn pages(count: usize) -> Vec<PageInfo> {
        (0..count).map(|_| page(200.0, 300.0)).collect()
    }

    fn view() -> View {
        View { zoom: 1.0, viewport: (500.0, 400.0), ..View::default() }
    }

    #[test]
    fn a_continuous_layout_stacks_the_pages() {
        let layout = view().layout(&pages(3));
        assert_eq!(layout.pages.len(), 3);
        assert!((layout.pages[1].y - (MARGIN + 300.0 + GAP)).abs() < 0.001);
        assert!((layout.height - (2.0 * MARGIN + 3.0 * 300.0 + 2.0 * GAP)).abs() < 0.001);
    }

    #[test]
    fn a_single_layout_holds_only_the_current_page() {
        let mut v = view();
        v.layout = Layout::Single;
        v.page = 1;
        let layout = v.layout(&pages(3));
        assert_eq!(layout.pages.len(), 1);
        assert_eq!(layout.pages[0].page, 1);
    }

    #[test]
    fn two_up_pairs_pages_and_leaves_the_cover_alone() {
        let mut v = view();
        v.layout = Layout::TwoUp;
        let layout = v.layout(&pages(5));
        assert_ne!(layout.pages[0].y, layout.pages[1].y, "the cover page has a row of its own");
        assert_eq!(layout.pages[1].y, layout.pages[2].y);
        assert_ne!(layout.pages[2].y, layout.pages[3].y);
        assert!(layout.pages[2].x > layout.pages[1].x);
        v.cover = false;
        let paired = v.layout(&pages(5));
        assert_eq!(paired.pages[0].y, paired.pages[1].y, "without a cover the first two pages share a row");
    }

    #[test]
    fn a_turn_swaps_the_placed_size() {
        let mut v = view();
        v.turns = 1;
        let layout = v.layout(&pages(1));
        assert!((layout.pages[0].w - 300.0).abs() < 0.001);
        assert!((layout.pages[0].h - 200.0).abs() < 0.001);
    }

    #[test]
    fn scrolling_never_leaves_the_content() {
        let mut v = view();
        v.scroll_y = 10_000.0;
        let layout = v.layout(&pages(3));
        v.clamp(&layout);
        assert!((v.scroll_y - (layout.height - v.viewport.1)).abs() < 0.001);
    }

    #[test]
    fn the_page_in_view_follows_the_scroll() {
        let mut v = view();
        let layout = v.layout(&pages(5));
        v.scroll_y = layout.pages[3].y + 10.0;
        assert_eq!(v.page_in_view(&layout), 3);
    }

    #[test]
    fn fit_width_fills_the_view() {
        let mut v = view();
        v.mode = ZoomMode::FitWidth;
        let zoom = v.zoom_for(&pages(1));
        assert!((zoom - (500.0 - 2.0 * MARGIN) / 200.0).abs() < 0.001);
        v.mode = ZoomMode::FitPage;
        assert!(v.zoom_for(&pages(1)) <= zoom);
    }
}
