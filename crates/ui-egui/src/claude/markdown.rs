//! An answer's Markdown, drawn with the theme's tokens. craft-markdown parses it (a CommonMark subset with tables);
//! the blocks become selectable labels, so a drag across several of them copies the lot.

use craft::flow::{FBlock, Fmt, Inline, Kind, ListInfo, Para};
use craft::ui::contract::{Props as _, Role, Show as _};
use craft::ui::runtime::env::Env;
use egui::text::{LayoutJob, TextFormat};
use egui::text_selection::LabelSelectionState;
use egui::{Align, Color32, CornerRadius, FontFamily, FontId, Galley, Label, Rect, Stroke, Ui, UiBuilder, pos2, vec2};

use super::face::{Face, Look as FaceLook};
use super::pages::{self, PageRef};

/// The colours and fonts of one drawing, taken from the theme once.
#[derive(Clone)]
struct Look {
    text: Color32,
    code_fg: Color32,
    code_bg: Color32,
    link: Color32,
    bar: Color32,
    muted: Color32,
    chip_fg: Color32,
    chip_bg: Color32,
    chip: FontId,
    chip_radius: f32,
    body: FontId,
    strong: FontId,
    mono: FontId,
    /// The size of headings 1, 2 and 3 and deeper.
    heading: [f32; 3],
    gap: f32,
}

/// The height of a line of 14-point body text is 22 points; other sizes keep the proportion.
const LEADING: f32 = 22.0 / 14.0;
/// The room a page chip has around its text, and between it and the text beside it.
const CHIP_PAD: f32 = 6.0;
const CHIP_GAP: f32 = 2.0;
const CHIP_HEIGHT: f32 = 18.0;

/// The panel's semibold face, or the regular one where it isn't installed.
pub(super) fn semibold(ui: &Ui) -> FontFamily {
    let family = FontFamily::Name(craft::ui::fonts::SEMIBOLD.into());
    if ui.fonts_mut(|fonts| fonts.families().contains(&family)) { family } else { FontFamily::Proportional }
}

pub(super) fn colour([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

impl Look {
    fn of(ui: &mut Ui) -> Self {
        let tokens = Env::of(ui).tokens.clone();
        let semibold = semibold(ui);
        let size = tokens.typography.title.size;
        Self {
            text: colour(tokens.color.text.normal.0),
            code_fg: colour(tokens.color.text.normal.0),
            code_bg: colour(tokens.color.surface.background.0),
            link: colour(tokens.color.accent.text.0),
            bar: colour(tokens.color.line.border.0),
            muted: colour(tokens.color.text.muted.0),
            chip_fg: colour(tokens.color.accent.on_soft.0),
            chip_bg: colour(tokens.color.accent.soft.0),
            chip: FontId::new(size - 2.0, FontFamily::Proportional),
            chip_radius: tokens.shape.radius.control - 2.0,
            body: FontId::new(size, FontFamily::Proportional),
            strong: FontId::new(size, semibold),
            mono: FontId::new(tokens.typography.mono.size, FontFamily::Monospace),
            heading: [tokens.typography.heading.size, tokens.typography.body_large.size, size],
            gap: size * 0.5,
        }
    }

    fn format(&self, fmt: &Fmt, base: &FontId) -> TextFormat {
        let mut format = TextFormat {
            font_id: base.clone(),
            color: self.text,
            line_height: Some((base.size * LEADING).round()),
            valign: Align::Center,
            ..Default::default()
        };
        if fmt.bold && base.family == FontFamily::Proportional {
            format.font_id.family = self.strong.family.clone();
        }
        if fmt.code {
            format.font_id = self.mono.clone();
            format.color = self.code_fg;
            format.background = self.code_bg;
        }
        format.italics = fmt.italic;
        if fmt.strike {
            format.strikethrough = Stroke::new(1.0, format.color);
        }
        if fmt.link.is_some() {
            format.color = self.link;
            format.underline = Stroke::new(1.0, self.link);
        }
        format
    }
}

/// Draws `text` as Markdown in `ui`; `salt` tells this answer's tables from another's. A page reference for which `link`
/// is true is drawn as a chip; the one clicked is returned.
pub fn show(ui: &mut Ui, text: &str, salt: (usize, usize), link: &dyn Fn(&PageRef) -> bool) -> Option<PageRef> {
    let look = Look::of(ui);
    let flow = craft_markdown::parse(text);
    let blocks = &flow.blocks;
    let mut counters = [0u32; 9];
    let mut previous: Option<ListInfo> = None;
    let mut clicked = None;
    ui.push_id(salt, |ui| {
        let mut i = 0;
        while i < blocks.len() {
            match &blocks[i] {
                FBlock::Para(p) if matches!(p.kind, Kind::Code) => {
                    let end = blocks[i..]
                        .iter()
                        .position(|b| !matches!(b, FBlock::Para(p) if matches!(p.kind, Kind::Code)))
                        .map_or(blocks.len(), |n| i + n);
                    code_block(ui, &look, &blocks[i..end]);
                    previous = None;
                    i = end;
                    continue;
                }
                FBlock::Para(p) => {
                    let number = p.list.filter(|l| l.ordered).map(|l| next_number(&mut counters, previous, l));
                    clicked = ui.push_id(i, |ui| paragraph(ui, &look, p, number, link)).inner.or(clicked.take());
                    let next_in_list = matches!(blocks.get(i + 1), Some(FBlock::Para(n)) if n.list.is_some());
                    ui.add_space(if p.list.is_some() && next_in_list { 2.0 } else { look.gap });
                    previous = p.list;
                }
                FBlock::Table(table) => {
                    clicked = ui.push_id(i, |ui| grid(ui, &look, table, link)).inner.or(clicked.take());
                    ui.add_space(look.gap);
                    previous = None;
                }
            }
            i += 1;
        }
    });
    clicked
}

/// The number an ordered item shows: the list's first number, then one more for each item that follows at its level.
fn next_number(counters: &mut [u32; 9], previous: Option<ListInfo>, item: ListInfo) -> u32 {
    let level = usize::from(item.level).min(8);
    let continues = previous.is_some_and(|p| p.ordered && usize::from(p.level) >= level);
    counters[level] = if continues { counters[level] + 1 } else { item.start.max(1) };
    counters[level]
}

/// A block of text laid out to be drawn as one selectable label, with the page chips in it.
#[derive(Default)]
struct Line {
    job: LayoutJob,
    /// Each chip and the characters of `job` it covers.
    chips: Vec<(PageRef, std::ops::Range<usize>)>,
}

impl Line {
    /// Adds the text of `para`. The references are looked for in the whole of it, so one may cross from plain to bold.
    fn add(&mut self, look: &Look, para: &Para, base: &FontId, link: &dyn Fn(&PageRef) -> bool) {
        let plain = Fmt::default();
        let parts: Vec<(&str, &Fmt)> = para
            .inlines
            .iter()
            .filter_map(|inline| match inline {
                Inline::Text(text, fmt) => Some((text.as_ref(), fmt)),
                Inline::Figure(alt) => Some((alt.as_ref(), &plain)),
                Inline::Equation { linear, .. } => Some((linear.as_ref(), &plain)),
                Inline::Field { result, fmt, .. } => Some((result.as_ref(), fmt)),
                _ => None,
            })
            .collect();
        // Code and links keep their own text: they are blanked out, byte for byte, before the search.
        let mut text = String::new();
        for (part, fmt) in &parts {
            if fmt.code || fmt.link.is_some() { text.extend(std::iter::repeat_n('\0', part.len())) } else { text.push_str(part) }
        }
        let mut refs = pages::find(&text).into_iter().filter(|r| link(r)).peekable();
        // `done` is how far the text is laid out: a reference may end in a later part than it starts in.
        let (mut start, mut done) = (0, 0);
        let after_chip = std::cell::Cell::new(false);
        for (part, fmt) in parts {
            let end = start + part.len();
            let plain_until = |job: &mut LayoutJob, done: usize, to: usize| {
                if done < to {
                    let gap = if after_chip.take() { CHIP_PAD + CHIP_GAP } else { 0.0 };
                    job.append(&part[done - start..to - start], gap, look.format(fmt, base));
                }
            };
            while let Some(r) = refs.next_if(|r| r.range.start < end) {
                plain_until(&mut self.job, done, r.range.start);
                done = r.range.end;
                let from = self.job.text.chars().count();
                // The page number stays on the line of its "p.".
                let label = r.label();
                let label = if r.file.is_none() { label.replace(' ', "\u{a0}") } else { label };
                let format = TextFormat { font_id: look.chip.clone(), color: look.chip_fg, ..look.format(&Fmt::default(), base) };
                self.job.append(&label, CHIP_PAD + CHIP_GAP, format);
                self.chips.push((r, from..self.job.text.chars().count()));
                after_chip.set(true);
            }
            plain_until(&mut self.job, done, end);
            done = done.max(end);
            start = end;
        }
    }

    /// Draws the text and its chips; returns the chip clicked.
    fn show(self, ui: &mut Ui, look: &Look) -> Option<PageRef> {
        let color = look.text;
        let (at, galley, response) = Label::new(self.job).selectable(true).layout_in_ui(ui);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text()));
        let chips: Vec<(PageRef, Vec<Rect>)> = self
            .chips
            .into_iter()
            .map(|(r, chars)| (r, chip_rects(&galley, &chars).into_iter().map(|c| c.translate(at.to_vec2())).collect()))
            .collect();
        for rect in chips.iter().flat_map(|(_, rects)| rects) {
            ui.painter().rect_filled(*rect, CornerRadius::same(look.chip_radius as u8), look.chip_bg);
        }
        LabelSelectionState::label_text_selection(ui, &response, at, galley, color, Stroke::NONE);
        let mut clicked = None;
        for (n, (r, rects)) in chips.into_iter().enumerate() {
            let name = crate::i18n::fmt(tl!("Go to page {page}"), &[("page", &r.page.to_string())]);
            let mut hit = false;
            for (part, rect) in rects.into_iter().enumerate() {
                hit |= Face::new(FaceLook::Bare, name.clone()).role(Role::LINK).id_salt(("page chip", n, part)).show_at(ui, rect).clicked();
            }
            if hit {
                clicked = Some(r);
            }
        }
        clicked
    }
}

/// The boxes around the characters `chars` of `galley`, one for each row they are on.
fn chip_rects(galley: &Galley, chars: &std::ops::Range<usize>) -> Vec<Rect> {
    let mut out = Vec::new();
    let mut start = 0;
    for row in &galley.rows {
        let end = start + row.glyphs.len();
        let (from, to) = (chars.start.max(start), chars.end.min(end));
        if from < to {
            let (first, last) = (&row.glyphs[from - start], &row.glyphs[to - 1 - start]);
            let (x0, x1) = (row.pos.x + first.pos.x, row.pos.x + last.max_x());
            let y = row.pos.y + row.size.y / 2.0;
            out.push(Rect::from_min_max(pos2(x0 - CHIP_PAD, y - CHIP_HEIGHT / 2.0), pos2(x1 + CHIP_PAD, y + CHIP_HEIGHT / 2.0)));
        }
        start += row.char_count_including_newline().0;
    }
    out
}

fn paragraph(ui: &mut Ui, look: &Look, para: &Para, number: Option<u32>, link: &dyn Fn(&PageRef) -> bool) -> Option<PageRef> {
    let base = match para.kind {
        Kind::Heading(n) => FontId::new(look.heading[usize::from(n.clamp(1, 3)) - 1], look.strong.family.clone()),
        Kind::Title => FontId::new(look.heading[0], look.strong.family.clone()),
        _ => look.body.clone(),
    };
    let mut line = Line::default();
    line.add(look, para, &base, link);
    match para.kind {
        Kind::Rule => {
            ui.separator();
            None
        }
        Kind::Quote => {
            let shown = ui.horizontal_top(|ui| {
                ui.add_space(12.0);
                // A text wraps in a column, not in a row.
                ui.vertical(|ui| line.show(ui, look)).inner
            });
            let rect = shown.response.rect;
            ui.painter().rect_filled(egui::Rect::from_min_size(rect.left_top(), vec2(3.0, rect.height())), 1.5, look.bar);
            shown.inner
        }
        _ => match para.list {
            Some(list) => {
                ui.horizontal_top(|ui| {
                    ui.add_space(f32::from(list.level) * 18.0);
                    let mark = number.map_or_else(|| "•".to_owned(), |n| n.to_string());
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let format = TextFormat { color: look.muted, ..look.format(&Fmt::default(), &look.body) };
                    let mark = ui.add(Label::new(LayoutJob::single_section(mark, format)));
                    ui.add_space((24.0 - mark.rect.width()).max(6.0));
                    ui.vertical(|ui| line.show(ui, look)).inner
                })
                .inner
            }
            None => line.show(ui, look),
        },
    }
}

fn code_block(ui: &mut Ui, look: &Look, blocks: &[FBlock]) {
    let mut job = LayoutJob::default();
    for (n, block) in blocks.iter().enumerate() {
        let FBlock::Para(para) = block else { continue };
        if n > 0 {
            job.append("\n", 0.0, TextFormat { font_id: look.mono.clone(), color: look.text, ..Default::default() });
        }
        for inline in &para.inlines {
            if let Inline::Text(text, _) = inline {
                job.append(text, 0.0, TextFormat { font_id: look.mono.clone(), color: look.code_fg, ..Default::default() });
            }
        }
    }
    egui::Frame::new().fill(look.code_bg).corner_radius(look.chip_radius + 2.0).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(Label::new(job).selectable(true));
    });
    ui.add_space(look.gap);
}

/// A table as wide as the answer: the header muted, a rule under each row, and the columns sharing the width by what
/// they hold.
fn grid(ui: &mut Ui, look: &Look, table: &craft::flow::FTable, link: &dyn Fn(&PageRef) -> bool) -> Option<PageRef> {
    const PAD: f32 = 7.0;
    const GAP: f32 = 12.0;
    let cell_font = FontId::new(look.body.size - 1.0, FontFamily::Proportional);
    let head = Look { text: look.muted, ..look.clone() };
    let rows: Vec<Vec<Line>> = table
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    let mut line = Line::default();
                    for block in &cell.blocks {
                        if let FBlock::Para(para) = block {
                            line.add(if cell.header { &head } else { look }, para, &cell_font, link);
                        }
                    }
                    line
                })
                .collect()
        })
        .collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return None;
    }
    let room = (ui.available_width() - GAP * (columns - 1) as f32).max(columns as f32);
    let mut natural = vec![1.0_f32; columns];
    for row in &rows {
        for (width, cell) in natural.iter_mut().zip(row) {
            *width = width.max(ui.fonts_mut(|fonts| fonts.layout_job(cell.job.clone())).size().x);
        }
    }
    // A long column takes no more than its share of a narrow panel from the short ones.
    let share = room / columns as f32;
    let capped: Vec<f32> = natural.iter().map(|w| w.min(share * 2.0)).collect();
    let total: f32 = capped.iter().sum();
    let mut clicked = None;
    for (r, row) in rows.into_iter().enumerate() {
        let top = ui.cursor().min + vec2(0.0, PAD);
        let (mut x, mut bottom) = (top.x, top.y);
        for (c, cell) in row.into_iter().enumerate() {
            let width = capped[c] * room / total;
            let max = Rect::from_min_size(pos2(x, top.y), vec2(width, f32::INFINITY));
            let mut child = ui.new_child(UiBuilder::new().id_salt((r, c)).max_rect(max).layout(egui::Layout::top_down(Align::Min)));
            clicked = cell.show(&mut child, look).or(clicked.take());
            bottom = bottom.max(child.min_rect().bottom());
            x += width + GAP;
        }
        let rect = Rect::from_min_max(ui.cursor().min, pos2(ui.cursor().min.x + ui.available_width(), bottom + PAD));
        ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, look.bar));
    }
    clicked
}
