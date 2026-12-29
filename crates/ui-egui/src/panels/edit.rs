use craft::behavior::{IconId, Selection};
use craft::keymap::mnemonic::literal;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{
    Bind, CollectionEvent, Entry, Gap, Outcome as _, Pad, Props as _, Scroll, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
    Trigger, clicked,
};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ListRow, RowInk, ThumbAspect};
use craft::ui::menu::Menu;
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Label;
use craft::ui::sections::{HeaderAction, HeaderStrength, Panel, Section};
use craft::ui::tile_grid::{CaptionPlace, Tile, TileGrid, TileGroup};

use super::{Availability, PdfCraftApp, ToolGroup, ToolItem, catalog};

/// The page operations Edit shows as a row of icon buttons, as Acrobat's Edit panel does.
const EDIT_PAGE_BUTTONS: [&str; 4] = ["page.rotate", "page.insert", "page.delete", "page.extract"];

/// Add content items shown before More.
const EDIT_CONTENT_SHOWN: usize = 5;

/// Other options: the tools Acrobat's Edit panel links to.
const EDIT_OTHER_TOOLS: [&str; 3] = ["combine", "redact", "form"];

/// Edit a PDF, laid out as Acrobat's Edit panel under the dock's header (its title, Back and Close): Format text
/// while text is being edited or added; Modify page as a row of icon buttons and Organize pages;
/// Add content with the rarer items under More; and Other options, the neighbouring tools.
/// Edit text & images itself is on the floating toolbar, and on from the moment Edit opens.
/// Every item comes from the catalogue, so its label, icon and availability have one source.
pub(super) fn edit_panel(app: &mut PdfCraftApp, ui: &mut egui::Ui, g: &'static ToolGroup) {
    let items = || g.sections.iter().flat_map(|s| s.items.iter());
    let item = |command: &str| items().find(|i| i.command == command);
    let mut run = None;
    let mut tool = None;
    // The dock already insets its body. Keep that gutter and give the sections their own vertical gap.
    Stack::new().label(tl!(g.label).to_string()).fill().pad(Pad::Tight).gap(Gap::Section).scroll(Scroll::vertical()).show(ui, |ui, _| {
        // Several objects selected: how many, and how to move them. Acrobat's panel has no idle hint.
        let count =
            app.active_ids().filter(|_| app.quick_tool == crate::QuickTool::EditText).map_or(0, |(i, _)| app.views[i].session.objects.count());
        if count > 0 {
            Text::new(crate::i18n::trn(crate::i18n::current(), count as u64, "{n} object selected", "{n} objects selected")).show(ui);
            Text::new(tl!("Drag the selection to move it. Esc clears the selection.").to_string()).show(ui);
        }
        // Format text at the top while text is selected or being added.
        format_section(app, ui);

        Section::fixed(tl!("Modify page").to_string()).strength(HeaderStrength::Overline).show(ui, |ui, _| {
            Row::new().show(ui, |ui, _| {
                for i in EDIT_PAGE_BUTTONS.iter().filter_map(|c| item(c)) {
                    // Enabled as the command itself is: a document that forbids page assembly refuses these.
                    IconButton::command(IconSpec::svg(IconId::new(i.icon)), i.command).show(ui);
                }
            });
            // Organize pages is a workspace of its own: its panel replaces this one, with the grid.
            if let Some(i) = item("page.organize")
                && clicked(&tool_row(ui, i.icon, tl!(i.label), i.availability, false))
            {
                // With no document there is no grid to open: the command asks for a file first.
                if app.active.is_some() {
                    tool = Some("organize");
                } else {
                    run = Some("page.organize");
                }
            }
        });

        Section::fixed(tl!("Add content").to_string()).strength(HeaderStrength::Overline).show(ui, |ui, _| {
            let content: Vec<_> = g
                .sections
                .iter()
                .filter(|s| s.title == "Add content")
                .flat_map(|s| s.items.iter())
                .filter(|i| i.command != "edit.edit_text")
                .collect();
            let shown = if app.edit_more { content.len() } else { EDIT_CONTENT_SHOWN.min(content.len()) };
            for i in content.iter().take(shown) {
                let resp = tool_row(ui, i.icon, tl!(i.label), i.availability, !i.actions.is_empty());
                // Header and footer, Watermark and Background open their Add / Update / Remove menu.
                if i.actions.is_empty() {
                    if clicked(&resp) {
                        run = Some(i.command);
                    }
                } else if let Some(cmd) = actions_menu(app, ui, &resp, i) {
                    run = Some(cmd);
                }
            }
            if content.len() > EDIT_CONTENT_SHOWN {
                let label = if app.edit_more { tl!("Less") } else { tl!("More") };
                if clicked(craft::ui::buttons::Link::new(label.to_string()).show(ui).response()) {
                    app.edit_more = !app.edit_more;
                }
            }
        });

        Section::fixed(tl!("Other options").to_string()).strength(HeaderStrength::Overline).show(ui, |ui, _| {
            for other in EDIT_OTHER_TOOLS.iter().filter_map(|id| catalog::group(id)) {
                if clicked(&tool_row(ui, other.icon, tl!(other.label), other.availability, false)) {
                    tool = Some(other.id);
                }
            }
        });
    });
    if let Some(id) = tool {
        app.select_tool(ui.ctx(), id);
    }
    if let Some(cmd) = run {
        app.run_command(&ui.ctx().clone(), cmd);
    }
}

/// A tool entry with further commands (Add / Update / Remove): pressing the row `opener` opens a
/// menu (a click or the activation key), and each command is enabled by its own needs. Returns the command chosen.
pub(super) fn actions_menu(app: &PdfCraftApp, ui: &mut egui::Ui, opener: &egui::Response, item: &ToolItem) -> Option<&'static str> {
    let entries: Vec<Entry<usize>> = item
        .actions
        .iter()
        .enumerate()
        .filter_map(|(n, id)| {
            let spec = pdfcraft_engine::commands::command(id)?;
            // Add stays usable with no document open: it asks for a file first.
            let enabled = (n == 0 && app.active.is_none()) || app.command_enabled(spec);
            Some(Entry::new(n, Label::from(literal(&crate::i18n::menu_label(spec.id, spec.label)))).enabled(enabled))
        })
        .collect();
    let picked = Menu::new(tl!(item.label).to_string()).opened_by(opener, Trigger::Click).pick(ui, &entries).picked?;
    item.actions.get(picked).and_then(|id| pdfcraft_engine::commands::command(id)).map(|spec| spec.id)
}

/// One row of the Edit panel: a monochrome icon and the label, as Acrobat draws them. A planned
/// item is dimmed and says when it ships when hovered; `menu` adds the row's More button.
fn tool_row(ui: &mut egui::Ui, icon: &'static str, label: &str, availability: Availability, menu: bool) -> egui::Response {
    let mut row = ListRow::new(label.to_string()).icon(IconSpec::svg(IconId::new(icon)));
    row = match availability {
        Availability::Ready => row,
        Availability::Planned(m) => row.ink(RowInk::Dimmed).tooltip(format!("{} {m}", tl!("Planned for milestone"))),
        Availability::Provider => row.ink(RowInk::Dimmed).tooltip(tl!("Optional: needs an AI provider you configure").to_string()),
    };
    if menu {
        // The disclosure arrow production shows at the end of Header and footer and Watermark; the whole row
        // opens the menu.
        row = row.trailing_named("\u{25BE}".to_owned(), tl!("Options").to_owned());
    }
    row.show(ui).response
}

/// The stamps a [`TileGrid`] lists: one tile per kind, in the order of their groups.
struct Stamps(usize);

impl craft::behavior::DisplayOrder<usize> for Stamps {
    fn len(&self) -> usize {
        self.0
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0).then_some(*key)
    }
}

impl craft::behavior::ItemSource<usize> for Stamps {
    /// Every stamp is a wide strip, as production draws them: six parts wide to one high.
    fn size_hint(&self, _at: usize) -> craft::behavior::SizeHint {
        craft::behavior::SizeHint::Aspect(6.0)
    }
}

/// Add a stamp: Dynamic, Sign Here and Standard Business stamps; click one, then click on the
/// page to place it.
pub(super) fn stamp_palette(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    use pdfcraft_engine::{StampGroup, StampKind};
    // The dock's group header already names the tool and closes it; a second title here showed "Add a stamp" twice.
    let shown = Panel::new(tl!("Add a stamp").to_string()).show(ui, |ui, _| {
        Stack::new().scroll(Scroll::vertical()).show(ui, |ui, _| {
            Text::new(tl!("Choose a stamp, then click on the page to place it.").to_string()).shade(Shade::Faint).show(ui);
            let titles = [
                (StampGroup::Dynamic, tl!("Dynamic")),
                (StampGroup::SignHere, tl!("Sign Here")),
                (StampGroup::StandardBusiness, tl!("Standard Business")),
            ];
            // The kinds in group order, and the headers' keys after every tile's.
            let mut kinds: Vec<(StampGroup, StampKind)> = Vec::new();
            let mut groups = Vec::new();
            for (n, (group, title)) in titles.iter().enumerate() {
                let start = kinds.len();
                kinds.extend(StampKind::ALL.into_iter().filter(|k| k.group() == *group).map(|k| (*group, k)));
                groups.push(TileGroup::new(1_000_000 + n, start, kinds.len() - start, title.to_uppercase()));
            }
            let mut selection = match app.quick_tool {
                crate::QuickTool::Stamp(current) => kinds.iter().position(|(_, kind)| *kind == current).map(Selection::single).unwrap_or_default(),
                _ => Selection::default(),
            };
            let before = selection.clone();
            let out = TileGrid::<usize>::new(tl!("Stamps").to_string())
                .natural_height(true)
                .justified()
                // Pictures this high keep every strip, the last of a group included, at one size across the panel.
                .zoom(craft::ui::tile_grid::GridZoom::Fixed(0.22))
                .caption(CaptionPlace::None)
                .select(SelectMode::Single)
                .selection(Bind::bound(&mut selection))
                .groups(&groups)
                .show_items(ui, &Stamps(kinds.len()), &mut |key, _| {
                    let Some((group, kind)) = kinds.get(*key).copied() else { return Tile::new(String::new()) };
                    let [r, g, b] = kind.color().map(|v| (v * 255.0) as u8);
                    let color = egui::Color32::from_rgb(r, g, b);
                    let (label, by) = (kind.label().to_string(), tl!("By name at time, date").to_string());
                    Tile::new(label.clone()).thumb(ThumbAspect::new(6, 1), move |cx, rect| paint_chip(cx, rect, group, &label, &by, color))
                });
            let chosen = selection.items.first().copied().filter(|_| selection != before).or_else(|| {
                out.response.events.into_iter().rev().find_map(|event| match event {
                    CollectionEvent::Activate(at) => Some(at),
                    _ => None,
                })
            });
            if let Some((_, kind)) = chosen.and_then(|at| kinds.get(at)) {
                app.quick_tool = crate::QuickTool::Stamp(*kind);
            }
            crate::stamps_ui::palette_section(app, ui);
        });
    });
    if shown.output.closed.is_some() || shown.output.action == Some(HeaderAction::Close) {
        app.set_left_open(false);
    }
}

/// A stamp's chip: its colour as a tinted frame (Sign Here as a pentagon pointing left, with the label
/// in white), the label, and the Dynamic stamps' second line.
fn paint_chip(
    cx: &craft::ui::primitives::ContentPainterCx<'_>,
    chip: egui::Rect,
    group: pdfcraft_engine::StampGroup,
    label: &str,
    by: &str,
    col: egui::Color32,
) {
    use craft::ui::primitives::{PaintShape, StrokeWidth};
    use craft::ui::style::DataColor;
    use egui::vec2;
    use pdfcraft_engine::StampGroup;
    // Sizes follow the chip's height, so the chip scales with its tile.
    let height = chip.height();
    let line = cx.stroke_width(StrokeWidth::Thin);
    let chip = chip.shrink2(vec2(0.0, line));
    if group == StampGroup::SignHere {
        let tip = height * 0.45;
        let pts =
            vec![chip.left_center(), chip.left_top() + vec2(tip, 0.0), chip.right_top(), chip.right_bottom(), chip.left_bottom() + vec2(tip, 0.0)];
        cx.with_draw(|draw| draw.data_fill(&PaintShape::Polygon(pts), DataColor::new(col)));
        centred_text(cx, chip.center() + vec2(tip / 2.0, 0.0), label, height * 0.28, egui::Color32::WHITE);
    } else {
        let shape = PaintShape::Rect(chip, egui::CornerRadius::same((height * 0.12).round().clamp(0.0, 255.0) as u8));
        cx.with_draw(|draw| {
            draw.data_fill(&shape, DataColor::new(col.gamma_multiply(0.1)));
            draw.stroke(&shape, StrokeWidth::Thin, DataColor::new(col));
        });
        let y = if group == StampGroup::Dynamic { chip.center().y - height * 0.1 } else { chip.center().y };
        centred_text(cx, egui::pos2(chip.center().x, y), label, height * 0.28, col);
        if group == StampGroup::Dynamic {
            centred_text(cx, egui::pos2(chip.center().x, chip.bottom() - height * 0.15), by, height * 0.19, col);
        }
    }
}

/// `text` in the proportional face, centred on `at`, in a colour from the stamp's data.
fn centred_text(cx: &craft::ui::primitives::ContentPainterCx<'_>, at: egui::Pos2, text: &str, size: f32, color: egui::Color32) {
    use craft::ui::fonts::FontRef;
    use craft::ui::primitives::{DocRun, DocText};
    use craft::ui::style::DataColor;
    let runs = [DocRun::new(text, FontRef::proportional(), size, DataColor::new(color))];
    let layout = cx.layout(&DocText::new(&runs));
    let pos = at - layout.galley.size() / 2.0;
    cx.with_draw(|draw| draw.galley(pos, &layout));
}

/// What Format text or Edit image formats in a view: the open paragraph, the box being typed, the selected added
/// text or image, or the style Add text gives the next text. The Edit panel and the format bar both show it.
pub(crate) enum Formatting {
    /// Text, with the open paragraph's selection formatting (none for added text), its page's fonts, and whether the
    /// hint for adding text applies.
    Text {
        target: Box<crate::format_text_ui::Target>,
        fmt: Option<crate::edit_text_ui::SelectionFormatting>,
        sources: Vec<(String, String)>,
        hint: bool,
    },
    /// The selected added image: its page, its place among the page's added content, and the image.
    Image { page: usize, index: usize, img: pdfcraft_engine::AddedImage },
}

/// The style Add text gives the next text, and the page it would go on.
#[derive(Clone, Copy)]
pub(crate) struct ArmedText<'a> {
    style: &'a pdfcraft_engine::AddedText,
    page: usize,
    /// The style's document font is `page`'s own; another page's doesn't carry over.
    owns_font: bool,
}

impl<'a> ArmedText<'a> {
    /// `style` for `page` of document `id`, whose document font came from `font_page`.
    pub(crate) fn new(
        style: &'a pdfcraft_engine::AddedText,
        id: pdfcraft_engine::DocId,
        page: usize,
        font_page: Option<(pdfcraft_engine::DocId, usize)>,
    ) -> Self {
        ArmedText { style, page, owns_font: font_page == Some((id, page)) }
    }
}

/// What a view formats (see [`Formatting`]): `session` is the view's, `doc` its document, `tool` the tool in use and
/// `armed` the style Add text gives the next text.
pub(crate) fn format_target(
    session: &crate::canvas::PageSession,
    doc: &pdfcraft_engine::Document,
    tool: crate::QuickTool,
    armed: ArmedText<'_>,
) -> Option<Formatting> {
    use crate::format_text_ui::Target;
    let page_fonts = |page: usize, include_choice_only: bool| -> Vec<(String, String)> {
        let fonts = doc.text_editor_fonts(page).into_iter();
        fonts.filter(|f| include_choice_only || !f.choice_only).map(|f| (f.resource, f.face)).collect()
    };
    // Editing a paragraph of existing text: its formatting, applied as it changes.
    if let Some(mut ed) = session.line_editor.clone() {
        let sources = page_fonts(ed.page, true);
        let fmt = ed.selection_formatting(&sources);
        ed.sync_selection_look(&fmt);
        return Some(Formatting::Text { target: Box::new(Target::Paragraph(Box::new(ed))), fmt: Some(fmt), sources, hint: false });
    }
    // Typing added text: the box's formatting, and alignment for the lines a selection touches.
    if let Some(draft) = session.content.draft.clone() {
        let hint = draft.index.is_none() && tool == crate::QuickTool::AddText;
        let sources = page_fonts(draft.page, false);
        return Some(Formatting::Text { target: Box::new(Target::Draft(Box::new(draft))), fmt: None, sources, hint });
    }
    if let Some((page, index)) = session.content.selected
        && let Some(item) = doc.added().iter().filter(|a| a.page == page).nth(index)
    {
        match &item.content {
            pdfcraft_engine::AddedContent::Image(img) => return Some(Formatting::Image { page, index, img: img.clone() }),
            pdfcraft_engine::AddedContent::Text(text) => {
                let target = Box::new(Target::Added { page, index, text: text.clone() });
                return Some(Formatting::Text { target, fmt: None, sources: page_fonts(page, false), hint: false });
            }
        }
    }
    (tool == crate::QuickTool::AddText).then(|| {
        let mut style = armed.style.clone();
        if !armed.owns_font {
            style.font_resource = None;
        }
        Formatting::Text { target: Box::new(Target::Armed(style)), fmt: None, sources: page_fonts(armed.page, false), hint: true }
    })
}

/// Edit a PDF ▸ Format text: for the selected added text (one undoable change), or the style
/// new text gets. Only while the format bar is hidden: it shows them on the page otherwise.
fn format_section(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    if !app.format_bar.hidden {
        return;
    }
    let Some((i, id)) = app.active_ids() else { return };
    let (Some(view), Some(doc)) = (app.views.get(i), app.session.get(id)) else { return };
    let armed = ArmedText::new(&app.text_style, id, view.current(), app.text_font_page);
    let Some(shown) = format_target(&view.session, doc, app.quick_tool, armed) else { return };
    if clicked(&IconButton::new(IconId::new("float")).label(tl!("Show on page")).show(ui).response) {
        app.format_bar.hidden = false;
        return;
    }
    match shown {
        Formatting::Text { target, fmt, sources, hint } => {
            if hint {
                crate::content_ui::hint(ui);
            }
            crate::format_text_ui::panel(app, ui, i, *target, fmt.as_ref(), &sources);
        }
        Formatting::Image { page, index, img } => match crate::content_ui::image_panel(ui, &img) {
            Some(crate::content_ui::ImageAction::Update(content)) => {
                app.apply_edit(ui.ctx(), pdfcraft_engine::Edit::UpdateContent { page, index, content });
            }
            Some(crate::content_ui::ImageAction::Replace) => app.replace_image_dialog(page, index),
            None => {}
        },
    }
}

impl PdfCraftApp {
    /// Format text changed while added text is being typed in view `index`: the box takes the new
    /// style at once and stays open. Text already on the page is updated with what has been typed,
    /// as one undoable change; new text waits until it is finished. Text typed after this styling
    /// starts from it too.
    pub(crate) fn restyle_draft(&mut self, ctx: &egui::Context, index: usize, mut style: pdfcraft_engine::AddedText) {
        // A gray or CMYK ink the colour no longer shows goes now (#6440): kept, the draft would
        // differ from the item the page reads back without it, and a later pick of the ink's
        // look would bring it back.
        style.drop_stale_ink();
        let Some(view) = self.views.get_mut(index) else { return };
        let Some(d) = view.session.content.draft.as_mut() else { return };
        let committed = d.style.clone();
        // `text` and `rect` stay what the page has; the rest is the new style.
        d.style = pdfcraft_engine::AddedText { text: committed.text.clone(), rect: committed.rect, ..style };
        d.focus = true;
        let id = view.id;
        self.text_font_page = d.style.font_resource.as_ref().map(|_| (id, d.page));
        self.text_style = pdfcraft_engine::AddedText { text: String::new(), rect: [0.0; 4], aligns: Vec::new(), ..d.style.clone() };
        let (page, item, raw_text, rect, next_style) = (d.page, d.index, d.text.clone(), d.rect, d.style.clone());
        // Text the selected font can't draw stays in the box, unwritten, until it is corrected (#125).
        let blocked = view.session.content.blocked().is_some();
        let text = raw_text.trim_end().to_string();
        let Some(item) = item.filter(|_| !text.trim().is_empty() && !blocked) else { return };
        let aligns = pdfcraft_engine::paragraph_align::remap(&raw_text, &text, &next_style.aligns);
        // Typing the page doesn't have yet goes in first, in the style the item has, as its own step, so Undo takes
        // back the restyle alone (#9549). Its rows keep the alignments from before the restyle, carried over to the
        // typed text. A font the restyle brings may be what the typed characters need: then both go in as one step.
        let typing = (text != committed.text && next_style.font_resource == committed.font_resource).then(|| pdfcraft_engine::AddedText {
            text: text.clone(),
            rect,
            aligns: pdfcraft_engine::paragraph_align::remap(&raw_text, &text, &committed.aligns),
            ..committed.clone()
        });
        let typed = typing.is_some();
        let before = match typing {
            Some(typing) => {
                let edit = pdfcraft_engine::Edit::UpdateContent { page, index: item, content: pdfcraft_engine::AddedContent::Text(typing.clone()) };
                if !self.apply_edit(ctx, edit) {
                    return;
                }
                typing
            }
            None => committed,
        };
        let updated = pdfcraft_engine::AddedText { text, rect, aligns, ..next_style };
        // A restyle that changes nothing (the colour the text had) adds no step, after the typing either.
        let written = if updated == before {
            typed.then_some(before)
        } else {
            let edit = pdfcraft_engine::Edit::UpdateContent { page, index: item, content: pdfcraft_engine::AddedContent::Text(updated.clone()) };
            self.apply_edit(ctx, edit).then_some(updated)
        };
        if let Some(now) = written
            && let Some(d) = self.views.get_mut(index).and_then(|v| v.session.content.draft.as_mut())
        {
            // What the page has now. The aligns stay those of the text in the box.
            d.style = pdfcraft_engine::AddedText { aligns: std::mem::take(&mut d.style.aligns), ..now };
            // The page has the box's text: its typing history restarts from it, even when the
            // restyle left the text as it was, so a Redo can't put undone typing back.
            let now = crate::edit_text_ui::Typed::of(d.text.clone(), d.selection, d.style.aligns.clone());
            d.history.restart(now);
            // Read back: the engine sets the box to the text's own height.
            let stored = self.session.get(id).and_then(|doc| doc.added().iter().filter(|a| a.page == page).nth(item));
            if let Some(pdfcraft_engine::AddedContent::Text(stored)) = stored.map(|a| &a.content) {
                d.source = stored.clone();
            }
        }
    }

    /// Apply the open paragraph's formatting as one change; the paragraph stays open.
    pub(crate) fn apply_line_format(&mut self, ctx: &egui::Context, index: usize, mut ed: crate::edit_text_ui::LineEditor) {
        // Typing the page doesn't have yet goes in first, as its own step, so Undo takes back the format alone (#9549).
        let typed = match ed.typing_style() {
            Some(style) => {
                let typing = pdfcraft_engine::Edit::EditTextBlock { page: ed.page, block: ed.block, text: ed.text.clone(), style };
                if !self.apply_edit(ctx, typing) {
                    self.views[index].session.line_editor = Some(ed);
                    return;
                }
                // The format names the paragraph by its place: it must still hold the typed text there (its words:
                // the page breaks the rows where they fit, so its breaks can differ from the box's). Typing can make
                // more than one paragraph of it (a new list row starts one): then the typing step is taken back, and
                // typing and format go in as one step, as before.
                let id = self.views[index].id;
                let kept = self
                    .session
                    .get(id)
                    .and_then(|doc| doc.text_blocks(ed.page).get(ed.block).map(|b| b.editor_text.split_whitespace().eq(ed.text.split_whitespace())))
                    .unwrap_or(false);
                if kept {
                    ed.typing_applied();
                } else if self.session.undo(id).is_err() {
                    self.views[index].session.line_editor = Some(ed);
                    return;
                }
                kept
            }
            None => false,
        };
        let style = ed.style();
        // A format that changed nothing (the colour the text had) adds no step after the typing.
        let unchanged = typed && style == pdfcraft_engine::BlockStyle::default();
        let edit = pdfcraft_engine::Edit::EditTextBlock { page: ed.page, block: ed.block, text: ed.text.clone(), style };
        if unchanged || self.apply_edit(ctx, edit) {
            ed.applied();
            if let Some(doc) = self.session.get(self.views[index].id)
                && let Some(block) = doc.text_blocks(ed.page).get(ed.block)
            {
                ed.refresh_source(block, doc.text_lines(ed.page));
                // The page has the paragraph's text: its typing history restarts from it.
                let now = crate::edit_text_ui::Typed::of(ed.text.clone(), ed.selection, ed.look.aligns.clone());
                ed.history.restart(now);
            }
        }
        self.views[index].session.line_editor = Some(ed);
    }
}
