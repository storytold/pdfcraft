//! Preferences: a list of tabs on the left and the chosen tab's settings on the right, with a
//! search over every tab. Each setting shows its name and description on the left and its control
//! on the right: a check box for an on/off setting, a drop-down list for one of several values.

use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, pos2, vec2};

use crate::PiDFApp;
use crate::canvas::{Fit, PageLayout, ViewDefaults};
use crate::motion::AnimationEffects;
use crate::scroll_speed::ScrollSpeed;
use crate::side_panels::ToolsSide;
use crate::theme::{self, ThemeKind, Tokens};
use crate::units::Unit;
use crate::widgets::{self, icons};

/// The height the Preferences dialog keeps below its scrolling settings for the buttons row.
pub(crate) const PREFERENCES_BUTTON_ROW: f32 = 52.0;

/// The least height the scrolling settings are given in very small windows.
pub(crate) const PREFERENCES_MIN_SCROLL: f32 = 60.0;

/// The least width a setting's name and description keep beside its control. Narrower than that,
/// the settings scroll sideways rather than squeeze the text.
const SETTING_TEXT_MIN: f32 = 150.0;

/// The least space between a setting's text and its control.
const SETTING_GAP: f32 = 16.0;

/// Search results listed under the search field from one tab, at most, so every tab the query
/// is in gets a place in the list.
const RESULTS_PER_TAB: usize = 3;

/// Search results listed under the search field, at most: [`RESULTS_PER_TAB`] from each tab.
const MAX_RESULTS: usize = RESULTS_PER_TAB * PrefTab::ALL.len();

/// The settings' height when the window has room: every tab gets the same, so the dialog keeps
/// its size from tab to tab. A tab taller than this scrolls.
pub(crate) const PREFERENCES_BODY_HEIGHT: f32 = 560.0;

/// The Preferences tabs, in the order the list shows them. The one chosen last is shown again
/// until PiDF quits; it isn't saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PrefTab {
    #[default]
    General,
    Appearance,
    Documents,
    Comment,
    FillSign,
    JavaScript,
    Customisation,
}

impl PrefTab {
    pub const ALL: [PrefTab; 7] =
        [PrefTab::General, PrefTab::Appearance, PrefTab::Documents, PrefTab::Comment, PrefTab::FillSign, PrefTab::JavaScript, PrefTab::Customisation];

    /// The tab's name, as the list shows it.
    pub fn label(self) -> &'static str {
        match self {
            PrefTab::General => tl!("General & Interface"),
            PrefTab::Appearance => tl_ctx!("theme", "Appearance"),
            PrefTab::Documents => tl!("Documents and view"),
            PrefTab::Comment => tl!("Comment"),
            PrefTab::FillSign => tl!("Fill & Sign"),
            PrefTab::JavaScript => "JavaScript",
            PrefTab::Customisation => tl!("Customisation"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            PrefTab::General => "settings",
            PrefTab::Appearance => "sun",
            PrefTab::Documents => "file-text",
            PrefTab::Comment => "message-square-text",
            PrefTab::FillSign => "pen-tool",
            PrefTab::JavaScript => "code-xml",
            PrefTab::Customisation => "palette",
        }
    }

    fn position(self) -> usize {
        PrefTab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    /// What the search finds in the tab: the names and descriptions of its settings and the values
    /// offered for them, as the tab shows them. `every_text_a_tab_shows_is_in_its_search_index`
    /// draws every tab and fails on a text it shows that is missing here, so the search can't fall
    /// behind the tabs. Texts made up while the tab is drawn (a file name, today's date, a
    /// percentage) are not listed.
    pub(crate) fn search_index(self) -> Vec<&'static str> {
        match self {
            PrefTab::General => vec![
                tl!("Interface language"),
                tl!("Interface size"),
                tl!("Auto follows the system's text size. Pages always render at the display's full resolution."),
                tl!("Tools panel side"),
                tl!("Navigation rail side"),
                tl!("Left"),
                tl!("Right"),
                tl!("Animation effects"),
                tl_ctx!("animation effects", AnimationEffects::System.label()),
                tl_ctx!("animation effects", AnimationEffects::On.label()),
                tl_ctx!("animation effects", AnimationEffects::Off.label()),
                tl!("Reopen the files that were open when PiDF last closed"),
                tl!("Restore the last view (page, zoom and page display) when a document is opened again"),
                tl!("Reload documents when their files change on disk"),
                tl!("Show a notice when a document is secured"),
                tl!("Recent files to keep"),
                tl!("Lowering this forgets the oldest files. At 0 there is no list."),
                tl!("Use system title bar"),
            ],
            PrefTab::Appearance => vec![
                tl!("Show Page Edge Shadows"),
                tl!("Interface text size"),
                tl!("The size of the interface's text alone; Interface size zooms everything."),
                tl!("Interface font"),
                tl!("Fonts that come with PiDF. Characters a font lacks are drawn in Inter."),
                tl!(
                    "Fonts that come with PiDF are listed first, then the fonts installed on this device. Characters a font lacks are drawn in Inter."
                ),
                tl_ctx!("theme", "Appearance"),
                tl!("Appearance mode"),
                tl!("Light theme"),
                tl!("Dark theme"),
                tl!("Highlight fields"),
            ],
            PrefTab::Documents => vec![
                tl!("Default page display"),
                tl!("Single page"),
                tl!("Two-page view"),
                tl!("Continuous scrolling"),
                tl!("Show gaps between pages"),
                tl!("Hide gaps to join page edges. Margins inside the PDF remain unchanged."),
                tl!("Full screen fills the screen with one page at a time"),
                tl!("Turn off to keep the page display, such as continuous scrolling, in full screen."),
                tl!("Esc leaves full screen"),
                tl!("Turn off so that only Ctrl+L (⌘L on macOS) leaves full screen, as for a kiosk display."),
                tl!("Default zoom"),
                tl!("Fit to width"),
                tl!("Zoom to page level"),
                tl!("Custom"),
                tl!("Used when a PDF doesn't ask for a layout or zoom. Continuous scrolling never snaps between pages."),
                tl!("Always use my default zoom and page layout"),
                tl!("Open web and email addresses written in the page text"),
                tl!("Only web (http, https) and email addresses open, and PiDF asks first, as for other links."),
                tl!("Units"),
                Unit::Inches.label(),
                Unit::Millimetres.label(),
                Unit::Centimetres.label(),
                Unit::Points.label(),
                tl!("For page sizes and margins."),
                tl!("Reference preview"),
                tl!("Show a reference preview when the pointer rests on a link"),
                tl!("Reference preview size"),
                tl!("How large the preview a right-click on a link shows is: 100% draws it at the page's zoom."),
                tl!("Also preview references the text names without a link (inferred)"),
                tl!("Scroll speed (mouse wheel and arrow keys)"),
                tl_ctx!("scroll speed", ScrollSpeed::Slow.label()),
                tl_ctx!("scroll speed", ScrollSpeed::Normal.label()),
                tl_ctx!("scroll speed", ScrollSpeed::Fast.label()),
                tl!("Invert middle-button drag"),
                tl!("Panning or auto-scrolling with the middle (wheel) button moves the page the other way."),
            ],
            PrefTab::Comment => {
                vec![tl!("Name on new comments"), tl!("Hide hover previews for highlights without comment text")]
            }
            PrefTab::FillSign => vec![
                tl!("Flatten Fill & Sign when saving"),
                tl!("Otherwise, ask on the first save after a signature is placed"),
                tl!("Text, marks and signatures become part of the page. Other comments stay editable."),
                tl!("Date format"),
                tl!("Fill & Sign dates"),
                tl!("Pattern"),
                tl!("Language"),
            ],
            PrefTab::JavaScript => vec![
                tl!("Enable Acrobat JavaScript"),
                tl!(
                    "Scripts run in a sandbox without file or network access. A script that asks to open a web page needs your permission first. With JavaScript off, Acrobat's standard format, validate and calculate functions still work."
                ),
            ],
            PrefTab::Customisation => vec![
                tl!("Theme file"),
                tl!(
                    "A theme file sets colours over Light or Dark. Edits to it show while PiDF runs. Choosing System, Light or Dark goes back to the built-in theme."
                ),
                tl!("Layout presets"),
                tl!(
                    "A preset keeps the panels, their sides and widths, the interface size and how documents open. Applying one never changes an open document."
                ),
                tl!("There is no settings folder to keep presets in."),
                tl!("No presets saved yet."),
                tl!("Reading colours"),
                tl!("Off"),
                tl!("Dark mode"),
                tl!("Black on white"),
                tl!("White on black"),
                tl!("Yellow on black"),
                tl!("Green on black"),
                tl!("Gamma"),
                tl!(
                    "Text and drawings turn light on a dark page and keep their hues; pictures keep their own colours. A higher gamma makes text bolder and brighter, a lower one thinner and dimmer."
                ),
                tl!("Original"),
                tl!("Text"),
                tl!("Page background"),
                tl!("Only change the colour of black text or line art"),
                tl!("Change the colour of line art as well as text"),
                tl!("Colours are remapped while rendering; the document itself never changes."),
            ],
        }
    }

    /// How many times `query` occurs in the tab's texts.
    fn matches(self, query: &str) -> usize {
        self.search_index().iter().map(|text| find_match_ranges(text, query).len()).sum()
    }
}

fn tab_id() -> egui::Id {
    egui::Id::unique("pidf_preferences_tab")
}

fn query_id() -> egui::Id {
    egui::Id::unique("pidf_preferences_search_query")
}

fn target_id() -> egui::Id {
    egui::Id::unique("pidf_preferences_search_target")
}

/// The tab Preferences shows.
pub(crate) fn selected_tab(ctx: &egui::Context) -> PrefTab {
    ctx.data(|d| d.get_temp(tab_id())).unwrap_or_default()
}

pub(crate) fn select_tab(ctx: &egui::Context, tab: PrefTab) {
    ctx.data_mut(|d| d.insert_temp(tab_id(), tab));
}

/// The texts in every tab that `query` occurs in, tab by tab, each once, at most
/// [`RESULTS_PER_TAB`] from a tab.
fn search_results(query: &str) -> Vec<(PrefTab, &'static str)> {
    let mut out: Vec<(PrefTab, &'static str)> = Vec::new();
    for tab in PrefTab::ALL {
        let mut taken = 0;
        for text in tab.search_index() {
            if taken < RESULTS_PER_TAB && !find_match_ranges(text, query).is_empty() && !out.contains(&(tab, text)) {
                out.push((tab, text));
                taken += 1;
            }
        }
    }
    out.truncate(MAX_RESULTS);
    out
}

/// A Preferences card's fill. The built-in themes keep their own shade. A theme file's `card`
/// is used as it is: its text colours were checked against that colour
/// (`pidf_ui_common::theme::RULES`), so a shade of our own could make them unreadable.
fn preference_card_fill(t: &Tokens) -> Color32 {
    if *t != Tokens::for_kind(t.kind) {
        return t.card;
    }
    if t.kind == ThemeKind::Light { Color32::from_rgb(0xF7, 0xF8, 0xFA) } else { Color32::from_rgb(0x24, 0x24, 0x28) }
}

/// Folds a character for case-insensitive search, folding dotted/dotless i variants
/// ('I', 'i', 'İ', 'ı') to 'i', Greek sigmas to 'σ', and otherwise following `char::to_lowercase`.
fn fold_search_char(c: char, mut f: impl FnMut(char)) {
    match c {
        'I' | 'i' | '\u{130}' | '\u{131}' => f('i'),
        'Σ' | 'σ' | 'ς' => f('σ'),
        _ => {
            for lc in c.to_lowercase() {
                f(lc);
            }
        }
    }
}

/// Finds non-overlapping (start_byte, end_byte) slices in `text` matching `query` case-insensitively.
/// All byte indices are guaranteed to align to valid char boundaries.
pub fn find_match_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let mut q_chars = Vec::new();
    for c in q.chars() {
        fold_search_char(c, |ch| q_chars.push(ch));
    }
    if q_chars.is_empty() {
        return Vec::new();
    }
    let char_indices: Vec<(usize, char)> = text.char_indices().collect();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < char_indices.len() {
        let mut matched = true;
        let mut text_char_count = 0;
        let mut q_idx = 0;

        while q_idx < q_chars.len() {
            if i + text_char_count >= char_indices.len() {
                matched = false;
                break;
            }
            let c = char_indices.get(i + text_char_count).map(|(_, ch)| *ch).unwrap_or('\0');
            let mut c_folded = ['\0'; 4];
            let mut len = 0;
            fold_search_char(c, |lc| {
                if len < c_folded.len() {
                    c_folded[len] = lc;
                    len += 1;
                }
            });
            if len == 0 || q_idx + len > q_chars.len() || q_chars.get(q_idx..q_idx + len) != Some(&c_folded[..len]) {
                matched = false;
                break;
            }
            q_idx += len;
            text_char_count += 1;
        }

        if matched
            && q_idx == q_chars.len()
            && text_char_count > 0
            && let Some(start_byte) = char_indices.get(i).map(|(pos, _)| *pos)
        {
            let end_byte = if let Some((pos, _)) = char_indices.get(i + text_char_count) { *pos } else { text.len() };
            ranges.push((start_byte, end_byte));
            i += text_char_count;
            continue;
        }
        i += 1;
    }
    ranges
}

/// Builds an `egui::text::LayoutJob` with yellow background for matching spans.
pub fn create_highlight_job(
    text: &str,
    ranges: &[(usize, usize)],
    normal_font: egui::FontId,
    normal_color: Color32,
) -> (egui::text::LayoutJob, usize) {
    let mut job = egui::text::LayoutJob::default();
    let normal_format = egui::text::TextFormat { font_id: normal_font.clone(), color: normal_color, ..Default::default() };
    let highlight_format = egui::text::TextFormat {
        font_id: egui::FontId::new(normal_font.size, egui::FontFamily::Proportional),
        color: Color32::BLACK,
        background: Color32::from_rgb(255, 220, 60),
        ..Default::default()
    };

    let mut cursor = 0;
    for &(start, end) in ranges {
        if start > cursor
            && let Some(sub) = text.get(cursor..start)
        {
            job.append(sub, 0.0, normal_format.clone());
        }
        if let Some(matched) = text.get(start..end) {
            job.append(matched, 0.0, highlight_format.clone());
        }
        cursor = end;
    }
    if cursor < text.len()
        && let Some(sub) = text.get(cursor..)
    {
        job.append(sub, 0.0, normal_format);
    }
    let count = ranges.len();
    (job, count)
}

/// Creates a `WidgetText` highlighting `query` in `text` and returning match count.
pub fn highlight_widget_text(text: &str, query: &str, normal_font: egui::FontId, normal_color: Color32) -> (egui::WidgetText, usize) {
    let ranges = find_match_ranges(text, query);
    if ranges.is_empty() {
        (egui::WidgetText::from(egui::RichText::new(text).font(normal_font).color(normal_color)), 0)
    } else {
        let (job, count) = create_highlight_job(text, &ranges, normal_font, normal_color);
        (egui::WidgetText::from(job), count)
    }
}

/// What the settings drawn in a tab do with the search: they highlight the query where it occurs
/// in their texts, scroll the first occurrence into view when the query changes, and scroll to a
/// result chosen from the search's list.
pub(crate) struct PrefSearchContext<'a> {
    pub query: &'a str,
    pub total_matches: usize,
    pub first_match_scrolled: bool,
    pub should_scroll: bool,
    /// The text of a result chosen from the search's list, scrolled into view once drawn.
    pub target: Option<String>,
    pub target_found: bool,
    /// Every indexed text drawn, for the test that keeps the index complete.
    #[cfg(test)]
    pub recorded: Vec<String>,
}

impl<'a> PrefSearchContext<'a> {
    pub fn new(query: &'a str, should_scroll: bool) -> Self {
        Self {
            query,
            total_matches: 0,
            first_match_scrolled: false,
            should_scroll,
            target: None,
            target_found: false,
            #[cfg(test)]
            recorded: Vec::new(),
        }
    }

    pub fn scroll_if_first_match(&mut self, resp: &egui::Response, count: usize) {
        if count > 0 && self.should_scroll && !self.first_match_scrolled {
            resp.scroll_to_me(Some(egui::Align::Center));
            self.first_match_scrolled = true;
        }
    }

    /// `text`, a text of the search index ([`PrefTab::search_index`]), was drawn as `resp`.
    fn indexed(&mut self, text: &str, resp: &egui::Response) {
        #[cfg(test)]
        self.recorded.push(text.to_owned());
        self.reached(resp, &[text]);
    }

    /// Scroll to `resp` if it shows the chosen result, one of `texts`.
    fn reached(&mut self, resp: &egui::Response, texts: &[&str]) {
        if !self.target_found && self.target.as_deref().is_some_and(|target| texts.contains(&target)) {
            resp.scroll_to_me(Some(egui::Align::Center));
            self.target_found = true;
        }
    }

    pub fn checkbox(&mut self, ui: &mut egui::Ui, checked: &mut bool, label: &str, t: &Tokens) -> egui::Response {
        let (widget_text, count) = highlight_widget_text(label, self.query, theme::regular(13.0), t.text);
        self.total_matches += count;
        let resp = ui.add(widgets::checkbox(checked, widget_text));
        self.scroll_if_first_match(&resp, count);
        self.indexed(label, &resp);
        resp
    }

    /// A text of the search index.
    pub fn label(&mut self, ui: &mut egui::Ui, text: &str, font: egui::FontId, color: Color32) -> egui::Response {
        let resp = self.label_dynamic(ui, text, font, color);
        self.indexed(text, &resp);
        resp
    }

    /// A text made up as it is drawn (a file name, today's date): highlighted, not indexed.
    pub fn label_dynamic(&mut self, ui: &mut egui::Ui, text: &str, font: egui::FontId, color: Color32) -> egui::Response {
        let (widget_text, count) = highlight_widget_text(text, self.query, font, color);
        self.total_matches += count;
        let resp = ui.label(widget_text);
        self.scroll_if_first_match(&resp, count);
        resp
    }

    pub fn label_primary(&mut self, ui: &mut egui::Ui, text: &str, t: &Tokens) -> egui::Response {
        self.label(ui, text, theme::regular(13.0), t.text)
    }

    pub fn label_secondary(&mut self, ui: &mut egui::Ui, text: &str, t: &Tokens) -> egui::Response {
        self.label(ui, text, theme::regular(11.5), t.text_muted)
    }

    /// [`Self::label_secondary`] for a text made up as it is drawn.
    pub fn secondary_dynamic(&mut self, ui: &mut egui::Ui, text: &str, t: &Tokens) -> egui::Response {
        self.label_dynamic(ui, text, theme::regular(11.5), t.text_muted)
    }

    /// A sub-section's heading.
    pub fn heading(&mut self, ui: &mut egui::Ui, text: &str, t: &Tokens) -> egui::Response {
        self.label(ui, text, theme::semibold(13.0), t.text)
    }

    /// One setting: its name and `description` on the left, wrapping, and its control (`control`,
    /// given the name's id to be labelled by) on the right, at the row's right edge.
    pub fn setting<R>(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        label: &str,
        description: Option<&str>,
        control: impl FnOnce(&mut egui::Ui, egui::Id) -> R,
    ) -> R {
        let width_id = ui.scope_id().with(("pidf-setting-control", label));
        let control_w: f32 = ui.data(|d| d.get_temp(width_id)).unwrap_or(160.0);
        let out = ui
            .horizontal_top(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let text_w = (ui.available_width() - control_w - SETTING_GAP - gap).max(SETTING_TEXT_MIN);
                let name = ui
                    .allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(text_w);
                        let name = self.label_primary(ui, label, t);
                        if let Some(description) = description {
                            self.label_secondary(ui, description, t);
                        }
                        name
                    })
                    .inner;
                // The control at the row's right edge, in what is left of it.
                let control = ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    let start = ui.cursor().right();
                    let out = control(ui, name.id);
                    (out, (start - ui.min_rect().left()).max(1.0))
                });
                let (out, used) = control.inner;
                // The control's width, for the next frame's text column.
                if (used - control_w).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(width_id, used));
                    ui.ctx().request_repaint();
                }
                out
            })
            .inner;
        ui.add_space(4.0);
        out
    }

    /// One of several values (`options`, each with its name), as a drop-down list beside the
    /// setting's name. Returns whether the value changed.
    #[expect(clippy::too_many_arguments, reason = "the parts of one setting row")]
    pub fn choice<T: PartialEq + Copy>(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        id_salt: &str,
        label: &str,
        description: Option<&str>,
        current: &mut T,
        options: &[(T, &'static str)],
    ) -> bool {
        #[cfg(test)]
        self.recorded.extend(options.iter().map(|(_, text)| (*text).to_owned()));
        let options: Vec<(T, &str)> = options.iter().map(|(v, text)| (*v, *text)).collect();
        self.choice_of(ui, t, id_salt, label, description, current, &options)
    }

    /// [`Self::choice`] with names made up as they are drawn ("90%").
    #[expect(clippy::too_many_arguments, reason = "the parts of one setting row")]
    pub fn choice_dynamic<T: PartialEq + Copy>(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        id_salt: &str,
        label: &str,
        description: Option<&str>,
        current: &mut T,
        options: &[(T, String)],
    ) -> bool {
        let options: Vec<(T, &str)> = options.iter().map(|(v, text)| (*v, text.as_str())).collect();
        self.choice_of(ui, t, id_salt, label, description, current, &options)
    }

    #[expect(clippy::too_many_arguments, reason = "the parts of one setting row, passed through from `choice`")]
    fn choice_of<T: PartialEq + Copy>(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        id_salt: &str,
        label: &str,
        description: Option<&str>,
        current: &mut T,
        options: &[(T, &str)],
    ) -> bool {
        let matches: usize = options.iter().map(|(_, text)| find_match_ranges(text, self.query).len()).sum();
        self.total_matches += matches;
        let names: Vec<&str> = options.iter().map(|(_, text)| *text).collect();
        let (changed, resp) = self.setting(ui, t, label, description, |ui, name| choice_box(ui, id_salt, name, current, options));
        self.scroll_if_first_match(&resp, matches);
        self.reached(&resp, &names);
        changed
    }
}

/// A drop-down list of `options` showing `current`, named by the label `name`. Keyboard: Tab
/// reaches it, Space or Enter opens it, Tab and Enter pick a value, Escape closes it.
fn choice_box<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    id_salt: &str,
    name: egui::Id,
    current: &mut T,
    options: &[(T, &str)],
) -> (bool, egui::Response) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let widest = options.iter().map(|(_, text)| widgets::text_width(ui, text, &font)).fold(0.0, f32::max);
    let width = widest + 2.0 * ui.spacing().button_padding.x + ui.spacing().icon_width + 8.0;
    let selected = options.iter().find(|(v, _)| v == current).map_or("", |(_, text)| *text);
    let mut changed = false;
    let resp = craft_ui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected)
        .width(width)
        .show_ui(ui, |ui| {
            for (value, text) in options {
                if ui.selectable_label(*current == *value, *text).clicked() {
                    changed |= *current != *value;
                    *current = *value;
                    ui.close();
                }
            }
        })
        .response
        .labelled_by(name);
    (changed, resp)
}

/// Whether the interface can draw a language picker's native name.
fn picker_text_is_drawable(ui: &egui::Ui, text: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (ui, text);
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        ui.fonts_mut(|fonts| fonts.has_glyphs(&egui::FontId::proportional(13.0), text))
    }
}

/// The date picker's displayed name.
pub(crate) fn date_language_picker_name(l: &pidf_engine::dates::DateLanguage, drawable: impl FnOnce(&str) -> bool) -> &'static str {
    match crate::i18n::Lang::from_code(l.code) {
        Some(language) => language.picker_name(drawable),
        None => l.name,
    }
}

/// Interactive search box widget at the top of Preferences.
fn preference_search_box_at(ui: &mut egui::Ui, t: &Tokens, query: &mut String, matches_count: Option<usize>, rect: Rect) -> egui::Response {
    let stroke = Stroke::new(1.0, t.border);
    ui.painter().rect(rect, CornerRadius::same(15), t.field, stroke, egui::StrokeKind::Inside);

    // Magnifying glass icon: 14pt icon centered vertically at (rect.min.x + 16, rect.center().y)
    let icon_rect = Rect::from_center_size(pos2(rect.min.x + 16.0, rect.center().y), vec2(14.0, 14.0));
    icons::paint(ui, icon_rect, "search", 14.0, t.text_muted);

    let badge_text = if !query.trim().is_empty() {
        let count = matches_count.unwrap_or(0);
        Some(crate::i18n::trn(crate::i18n::current(), count as u64, "{n} match", "{n} matches"))
    } else {
        None
    };

    let mut right_cursor = rect.max.x;
    let edit_id = ui.auto_id_with("search_input");

    if !query.is_empty() {
        let clear_rect = Rect::from_center_size(pos2(right_cursor - 14.0, rect.center().y), vec2(16.0, 16.0));
        let clear_resp = ui.interact(clear_rect, ui.auto_id_with("clear_search"), Sense::click());
        clear_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Clear search")));
        icons::paint(ui, clear_rect, "x", 12.0, if clear_resp.hovered() { t.text } else { t.text_muted });
        if clear_resp.clicked() {
            query.clear();
            let state = egui::text_edit::TextEditState::default();
            state.store(ui.ctx(), edit_id);
        }
        right_cursor -= 28.0;
    }

    if let Some(ref text) = badge_text {
        let font = theme::medium(11.0);
        let count = matches_count.unwrap_or(0);
        let badge_color = if count > 0 { t.accent_text } else { t.text_muted };
        let galley = crate::bidi::layout_ui(ui, text.clone(), font, badge_color);
        let bw = galley.size().x;
        let badge_pos = pos2(right_cursor - bw - 4.0, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(badge_pos, galley, badge_color);
        let badge_rect = Rect::from_min_size(badge_pos, vec2(bw, 16.0));
        let badge_resp = ui.interact(badge_rect, ui.auto_id_with("search_match_count"), Sense::hover());
        badge_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text.clone()));
        right_cursor -= bw + 8.0;
    }

    let edit_rect = Rect::from_min_max(pos2(rect.min.x + 28.0, rect.min.y), pos2(right_cursor.max(rect.min.x + 30.0), rect.max.y));
    let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(edit_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let edit = child_ui.add(
        egui::TextEdit::singleline(query)
            .id(edit_id)
            .hint_text(tl!("Search settings…"))
            .frame(egui::Frame::NONE)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(edit_rect.width()),
    );
    edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Search settings…")));

    if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        query.clear();
        let state = egui::text_edit::TextEditState::default();
        state.store(ui.ctx(), edit_id);
    }
    edit
}

/// Top header for Preferences: the title on the left, the search box on the right, and under it,
/// while there is a query, the list of what it found in every tab: choosing one shows its tab and
/// scrolls to it.
pub(crate) fn preferences_header(ui: &mut egui::Ui, t: &Tokens) {
    let mut query: String = ui.data(|d| d.get_temp(query_id())).unwrap_or_default();
    let full_w = ui.available_width();
    let header_h = 30.0;
    let (header_rect, _) = ui.allocate_exact_size(vec2(full_w, header_h), Sense::hover());
    let title_rect = Rect::from_min_max(header_rect.min, pos2(header_rect.min.x + 240.0, header_rect.max.y));
    let mut title_ui = ui.new_child(egui::UiBuilder::new().max_rect(title_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    title_ui.label(RichText::new(tl!("Preferences")).font(theme::semibold(18.0)).color(t.text));

    let search_w = 260.0_f32.min(full_w - 140.0).max(140.0);
    let search_rect = Rect::from_min_max(pos2(header_rect.max.x - search_w, header_rect.min.y), header_rect.max);
    let count: usize = PrefTab::ALL.iter().map(|tab| tab.matches(&query)).sum();
    let match_count = (!query.trim().is_empty()).then_some(count);
    let before = query.clone();
    let edit = preference_search_box_at(ui, t, &mut query, match_count, search_rect);
    if query != before {
        ui.data_mut(|d| d.insert_temp(query_id(), query.clone()));
        ui.ctx().request_repaint();
    }
    search_results_list(ui, t, &query, query != before, &edit, search_rect);
}

/// The search's results, under its field: each text the query occurs in, with its tab. Arrow keys
/// in the field move through them and Enter chooses one; so does a click.
fn search_results_list(ui: &mut egui::Ui, t: &Tokens, query: &str, typed: bool, edit: &egui::Response, field: Rect) {
    #[derive(Clone, Copy, Default)]
    struct State {
        open: bool,
        highlight: usize,
    }
    let id = egui::Id::unique("pidf_preferences_search_results");
    let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let results = if query.trim().is_empty() { Vec::new() } else { search_results(query) };
    if typed {
        state = State { open: !results.is_empty(), highlight: 0 };
    }
    let last = results.len().saturating_sub(1);
    let mut chosen = None;
    let mut typed_or_moved = typed;
    if edit.has_focus() || edit.lost_focus() {
        let (down, up, enter) =
            ui.input(|i| (i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::Enter)));
        if down {
            state.highlight = if state.open { (state.highlight + 1).min(last) } else { 0 };
            state.open = !results.is_empty();
        }
        if up {
            state.highlight = state.highlight.saturating_sub(1);
        }
        typed_or_moved |= down || up;
        if enter && state.open {
            chosen = results.get(state.highlight.min(last)).copied();
        }
    }
    if state.open && !results.is_empty() {
        // A popup of the search field, so it takes clicks above the Preferences dialog (a modal).
        let width = field.width().max(300.0);
        let shown = egui::Popup::from_response(edit)
            .id(id.with("list"))
            .open(true)
            .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
            .align(egui::RectAlign::BOTTOM_START)
            .gap(4.0)
            .width(width)
            .show(|ui| {
                ui.set_width(width);
                ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
                    n.set_role(egui::accesskit::Role::ListBox);
                    n.set_label(tl!("Search results"));
                });
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    for (i, (tab, text)) in results.iter().enumerate() {
                        let label = format!("{} › {}", tab.label(), text);
                        let highlighted = i == state.highlight.min(last);
                        let row = egui::Button::selectable(highlighted, RichText::new(&label).color(t.text)).truncate();
                        // Left-aligned like a menu, so a short row lines up with the truncated ones.
                        let resp = ui.add(row.min_size(egui::vec2(width, 0.0))).on_hover_text(&label);
                        if highlighted && typed_or_moved {
                            resp.scroll_to_me(None);
                        }
                        if resp.clicked() {
                            chosen = Some((*tab, *text));
                        }
                    }
                });
            });
        let list = shown.map(|inner| inner.response.rect);
        // A press anywhere but on the field or the list puts the list away.
        let away = ui.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !field.contains(p) && !list.is_some_and(|r| r.contains(p)))
        });
        if away || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            state.open = false;
        }
    }
    if let Some((tab, text)) = chosen {
        select_tab(ui.ctx(), tab);
        ui.data_mut(|d| d.insert_temp(target_id(), text.to_owned()));
        state.open = false;
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(id, state));
}

/// The tabs on the left and the chosen tab's settings on the right, scrolling in `max_height`.
/// Returns the settings' scroll area, whose content width says how wide the settings need to be.
pub(crate) fn preferences_body(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, max_height: f32) -> egui::scroll_area::ScrollAreaOutput<()> {
    let query: String = ui.data(|d| d.get_temp(query_id())).unwrap_or_default();
    let searching = !query.trim().is_empty();
    let counts: [usize; 7] = PrefTab::ALL.map(|tab| if searching { tab.matches(&query) } else { 0 });
    let mut tab = selected_tab(ui.ctx());
    // A new query that occurs only in other tabs shows the first of them.
    let last_query_id = egui::Id::unique("pidf_pref_last_query");
    let last_query: String = ui.data(|d| d.get_temp(last_query_id)).unwrap_or_default();
    let query_changed = query != last_query;
    if query_changed {
        ui.data_mut(|d| d.insert_temp(last_query_id, query.clone()));
        if searching
            && counts.get(tab.position()).is_some_and(|c| *c == 0)
            && let Some(first) = PrefTab::ALL.iter().zip(counts).find(|(_, c)| *c > 0).map(|(tab, _)| *tab)
        {
            tab = first;
            select_tab(ui.ctx(), first);
        }
    }
    let target: Option<String> = ui.data(|d| d.get_temp(target_id()));
    let mut ctx = PrefSearchContext::new(&query, searching && query_changed);
    ctx.target = target.clone();
    let out = ui
        .horizontal_top(|ui| {
            // The tabs scroll too, in a window too short for all of them.
            let chosen = egui::ScrollArea::vertical()
                .id_salt("preferences-tabs-scroll")
                .max_height(max_height)
                .show(ui, |ui| tab_list(ui, t, tab, searching.then_some(counts)))
                .inner;
            if let Some(chosen) = chosen {
                tab = chosen;
                select_tab(ui.ctx(), chosen);
            }
            let x = ui.cursor().left() + 6.0;
            ui.add_space(14.0);
            let out = ui
                .vertical(|ui| {
                    settings_scroll(ui, tab, max_height, |ui| {
                        egui::Frame::new()
                            .fill(preference_card_fill(t))
                            .stroke(Stroke::new(1.0, t.border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(14, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                tab_content(tab, ui, app, t, &mut ctx);
                            });
                    })
                })
                .inner;
            let top = ui.min_rect().top();
            ui.painter().vline(x, top..=top + out.inner_rect.height(), Stroke::new(1.0, t.divider));
            out
        })
        .inner;
    // A chosen result is scrolled to once; one that isn't drawn (in a part of the tab that is
    // hidden) is let go too.
    if target.is_some() {
        ui.data_mut(|d| d.remove::<String>(target_id()));
    }
    out
}

/// The settings of `tab` in a scroll area of their own, so each tab keeps its scroll position. A
/// scrollbar of its own: the floating one lies over the right edge of full-width rows (#3557). In
/// a window narrower than the settings need, they scroll sideways rather than squeeze or push the
/// dialog off the window.
pub(crate) fn settings_scroll(
    ui: &mut egui::Ui,
    tab: PrefTab,
    max: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::scroll_area::ScrollAreaOutput<()> {
    ui.scope(|ui| {
        ui.spacing_mut().scroll.floating = false;
        ui.spacing_mut().scroll.bar_inner_margin = 14.0;
        ui.spacing_mut().scroll.bar_outer_margin = 2.0;
        if ui.style().scroll_animation != egui::style::ScrollAnimation::none() {
            ui.style_mut().scroll_animation = egui::style::ScrollAnimation::duration(0.25);
        }
        // A scroll area starts from the room the dialog offers it, and a modal offers more each
        // frame for the first few, so with OK outside the scroll the dialog would grow over those
        // frames. Taking the full height whatever the tab holds opens the dialog at full size and
        // keeps it there from tab to tab.
        egui::ScrollArea::both()
            .id_salt(("preferences-dialog-scroll", tab))
            .auto_shrink([false, false])
            .max_height(max)
            .min_scrolled_height(max)
            .animated(true)
            .show(ui, add_contents)
    })
    .inner
}

/// The list of tabs, top to bottom. Assistive technology reads it as a tab list; a tab is chosen
/// with a click, Enter or Space, or by moving to it with the arrow keys or Tab. With a query, each
/// tab says how many times the query occurs in it.
fn tab_list(ui: &mut egui::Ui, t: &Tokens, current: PrefTab, counts: Option<[usize; 7]>) -> Option<PrefTab> {
    let font = theme::medium(13.0);
    let bold = theme::semibold(13.0);
    let widest = PrefTab::ALL.iter().map(|tab| widgets::text_width(ui, tab.label(), &bold)).fold(0.0, f32::max);
    let badge_w = if counts.is_some() { 28.0 } else { 0.0 };
    let chrome = 12.0 + 16.0 + 8.0 + badge_w + 12.0;
    // At most 40% of the dialog: in a narrow window a long tab name is cut with "…" (and shown
    // whole on hover) rather than squeeze the settings.
    let width = (chrome + widest).min((ui.available_width() * 0.4).max(chrome + 40.0));
    let label_w = width - chrome;
    let row_h = (ui.fonts_mut(|f| f.row_height(&bold)) + 14.0).max(30.0);
    let mut chosen = None;
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
            n.set_role(egui::accesskit::Role::TabList);
            n.set_label(tl!("Preferences"));
        });
        ui.spacing_mut().item_spacing.y = 2.0;
        let mut focused = None;
        for (i, tab) in PrefTab::ALL.into_iter().enumerate() {
            let selected = tab == current;
            let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
            let resp = ui.interact(rect, tab_widget_id(i), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tab, true, tab.label()));
            // A tab is selected, not toggled: what egui's `WidgetInfo::selected` would say.
            ui.ctx().accesskit_node_builder(resp.id, |n| n.set_selected(selected));
            let count = counts.and_then(|c| c.get(i).copied()).unwrap_or(0);
            let press = theme::Press::track(ui, &resp);
            if selected {
                ui.painter().rect_filled(rect, CornerRadius::same(6), t.accent_soft);
                ui.painter().rect_filled(
                    Rect::from_min_size(rect.min + vec2(0.0, 6.0), vec2(3.0, rect.height() - 12.0)),
                    CornerRadius::same(2),
                    t.accent,
                );
            } else {
                press.wash(ui, rect, 6, false);
            }
            let body = rect.translate(press.offset());
            let fg = if counts.is_some() && count == 0 && !selected { t.text_faint } else { t.text };
            icons::paint(
                ui,
                Rect::from_center_size(pos2(body.left() + 20.0, body.center().y), vec2(16.0, 16.0)),
                tab.icon(),
                16.0,
                if selected { t.accent } else { t.text_muted },
            );
            widgets::paint_left(
                ui,
                pos2(body.left() + 36.0, body.center().y),
                tab.label(),
                if selected { bold.clone() } else { font.clone() },
                fg,
                label_w + 4.0,
            );
            let resp = if label_w + 0.5 < widest { resp.on_hover_text(tab.label()) } else { resp };
            if count > 0 {
                let text = count.to_string();
                let galley = ui.painter().layout_no_wrap(text, theme::semibold(11.0), t.accent_text);
                let pill = Rect::from_center_size(pos2(body.right() - 18.0, body.center().y), vec2(galley.size().x + 10.0, 16.0));
                ui.painter().rect_filled(pill, CornerRadius::same(8), t.accent_soft);
                ui.painter().galley(pill.center() - galley.size() / 2.0, galley, t.accent_text);
            }
            if resp.has_focus() {
                ui.painter().rect_stroke(rect.shrink(1.0), CornerRadius::same(6), Stroke::new(2.0, t.accent_text), egui::StrokeKind::Inside);
            }
            if resp.has_focus() {
                focused = Some(i);
            }
            if theme::hand(resp).clicked() {
                chosen = Some(tab);
            }
        }
        // The selection follows the keyboard: a tab reached with the arrow keys (egui moves the
        // focus to the tab above or below, at the end of a pass) or with Tab is chosen.
        let last_id = egui::Id::unique("pidf_preferences_tab_focus");
        let last: Option<usize> = ui.data(|d| d.get_temp(last_id)).flatten();
        if let Some(i) = focused
            && last != Some(i)
        {
            chosen = PrefTab::ALL.get(i).copied();
        }
        ui.data_mut(|d| d.insert_temp(last_id, focused));
    });
    chosen
}

fn tab_widget_id(i: usize) -> egui::Id {
    egui::Id::unique(("pidf_preferences_tab_button", i))
}

/// The settings of `tab`.
fn tab_content(tab: PrefTab, ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    match tab {
        PrefTab::General => card_general(ui, app, t, ctx),
        PrefTab::Appearance => card_appearance(ui, app, t, ctx),
        PrefTab::Documents => card_documents_and_view(ui, app, t, ctx),
        PrefTab::Comment => card_identity(ui, app, t, ctx),
        PrefTab::FillSign => card_fill_and_sign(ui, app, t, ctx),
        PrefTab::JavaScript => card_javascript(ui, app, t, ctx),
        PrefTab::Customisation => card_customisation(ui, app, t, ctx),
    }
}

/// General & Interface.
fn card_general(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    let (selected, picker) = {
        let drawable = |text: &str| picker_text_is_drawable(ui, text);
        let selected =
            crate::i18n::Lang::from_code(&app.language).map_or_else(|| tl!("Auto").to_owned(), |language| language.picker_name(drawable).to_owned());
        let picker = crate::i18n::Lang::for_picker_by(|language| language.picker_name(drawable))
            .into_iter()
            .map(|language| (language, language.picker_name(drawable)))
            .collect::<Vec<_>>();
        (selected, picker)
    };
    let before = app.language.clone();
    ctx.setting(ui, t, tl!("Interface language"), None, |ui, name| {
        craft_ui::ComboBox::from_id_salt("interface-language")
            .selected_text(selected)
            .width(160.0)
            .show_ui(ui, |ui| {
                if ui.selectable_value(&mut app.language, crate::i18n::AUTO.to_string(), tl!("Auto")).clicked() {
                    ui.close();
                }
                for (language, name) in &picker {
                    if ui.selectable_value(&mut app.language, language.code().to_string(), *name).clicked() {
                        ui.close();
                    }
                }
            })
            .response
            .labelled_by(name);
    });
    if app.language != before {
        crate::i18n::set_current(crate::i18n::Lang::from_pref(&app.language));
    }

    use crate::ui_scale;
    let native = ui.ctx().native_pixels_per_point().unwrap_or(1.0);
    let auto_percent = ui_scale::percent(ui_scale::drawn(None, app.system_text_scale, native));
    let auto = crate::i18n::fmt(tl!("Auto ({percent}%)"), &[("percent", &auto_percent.to_string())]);
    let selected = app.ui_scale.map_or_else(|| auto.clone(), |f| format!("{}%", ui_scale::percent(f)));
    ctx.setting(
        ui,
        t,
        tl!("Interface size"),
        Some(tl!("Auto follows the system's text size. Pages always render at the display's full resolution.")),
        |ui, name| {
            craft_ui::ComboBox::from_id_salt("interface-size")
                .selected_text(selected)
                .width(130.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut app.ui_scale, None, auto).clicked() {
                        ui.close();
                    }
                    for p in ui_scale::PRESETS {
                        let factor = f32::from(p) / 100.0;
                        if ui.selectable_label(app.ui_scale.is_some_and(|f| ui_scale::percent(f) == u32::from(p)), format!("{p}%")).clicked() {
                            app.ui_scale = Some(factor);
                            ui.close();
                        }
                    }
                })
                .response
                .labelled_by(name);
        },
    );

    let sides = [(ToolsSide::Left, tl!("Left")), (ToolsSide::Right, tl!("Right"))];
    let mut side = if app.side_panels.tools_on_right() { ToolsSide::Right } else { ToolsSide::Left };
    if ctx.choice(ui, t, "tools-panel-side", tl!("Tools panel side"), None, &mut side, &sides) {
        app.side_panels.tools_side = side;
    }
    let mut rail = if app.side_panels.rail_on_right() { ToolsSide::Right } else { ToolsSide::Left };
    if ctx.choice(ui, t, "navigation-rail-side", tl!("Navigation rail side"), None, &mut rail, &sides) {
        app.side_panels.rail_side = rail;
    }
    ctx.choice(
        ui,
        t,
        "animation-effects",
        tl!("Animation effects"),
        None,
        &mut app.animation_effects,
        &[
            (AnimationEffects::System, tl_ctx!("animation effects", AnimationEffects::System.label())),
            (AnimationEffects::On, tl_ctx!("animation effects", AnimationEffects::On.label())),
            (AnimationEffects::Off, tl_ctx!("animation effects", AnimationEffects::Off.label())),
        ],
    );
    ui.add_space(4.0);

    #[cfg(not(target_arch = "wasm32"))]
    ctx.checkbox(ui, &mut app.reopen_last_session, tl!("Reopen the files that were open when PiDF last closed"), t);
    #[cfg(not(target_arch = "wasm32"))]
    ctx.checkbox(ui, &mut app.restore_last_view, tl!("Restore the last view (page, zoom and page display) when a document is opened again"), t);
    #[cfg(not(target_arch = "wasm32"))]
    ctx.checkbox(ui, &mut app.reload_changed_files, tl!("Reload documents when their files change on disk"), t);
    ctx.checkbox(ui, &mut app.show_secured_notice, tl!("Show a notice when a document is secured"), t);

    #[cfg(not(target_arch = "wasm32"))]
    {
        ui.add_space(4.0);
        ctx.setting(ui, t, tl!("Recent files to keep"), Some(tl!("Lowering this forgets the oldest files. At 0 there is no list.")), |ui, name| {
            ui.add(egui::DragValue::new(&mut app.recent_limit).range(0..=crate::RECENT_FILES_MAX)).labelled_by(name);
        });
    }

    if app.window_controls.is_some() {
        ctx.checkbox(ui, &mut app.system_title_bar, tl!("Use system title bar"), t).on_hover_text(tl!(
            "Show a basic title bar for the window buttons instead of the tab strip. GNOME doesn't draw title bars for apps, so this one doesn't follow its theme."
        ));
    }
}

/// Appearance.
fn card_appearance(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    if ctx.checkbox(ui, &mut app.show_page_edge_shadows, tl!("Show Page Edge Shadows"), t).changed() {
        ui.ctx().request_repaint();
    }
    ui.add_space(4.0);
    let sizes: Vec<(u16, String)> = crate::theme::TEXT_SIZES.iter().map(|p| (*p, format!("{p}%"))).collect();
    ctx.choice_dynamic(
        ui,
        t,
        "interface-text-size",
        tl!("Interface text size"),
        Some(tl!("The size of the interface's text alone; Interface size zooms everything.")),
        &mut app.text_size,
        &sizes,
    );
    interface_font(ui, app, t, ctx);
    ui.add_space(8.0);
    crate::appearance::preferences_section_with_context(ui, app, t, ctx);
}

/// Preferences ▸ Appearance ▸ Interface font: the fonts PiDF ships, then, where there are any, a
/// line, "Fonts on this device" and every family installed here (`app/installed_fonts.rs`).
fn interface_font(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    let device = crate::app::installed_fonts::device_fonts_offered();
    let description = if device {
        tl!("Fonts that come with PiDF are listed first, then the fonts installed on this device. Characters a font lacks are drawn in Inter.")
    } else {
        tl!("Fonts that come with PiDF. Characters a font lacks are drawn in Inter.")
    };
    ctx.setting(ui, t, tl!("Interface font"), Some(description), |ui, name| font_list(ui, app, t, name, device));
    if let crate::theme::UiFont::Installed(name) = &app.ui_font
        && app.installed_fonts.missing.as_deref() == Some(name.as_str())
    {
        let notice =
            crate::i18n::fmt(tl!("{name} isn't installed on this device, so Inter is used until another font is picked."), &[("name", name)]);
        ctx.secondary_dynamic(ui, &notice, t);
    }
}

/// The interface font's drop-down list. It scrolls, with a filter field at the top; a long family
/// name is cut with "…" and shown whole on hover. Names are drawn in the interface font, not in
/// their own (which would read every font). A section with nothing in it isn't shown.
fn font_list(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, name: egui::Id, device: bool) {
    use crate::theme::UiFont;
    const ROW_WIDTH: f32 = 300.0;
    let filter_id = egui::Id::unique("pidf_interface_font_filter");
    let opened_id = egui::Id::unique("pidf_interface_font_opened");
    let mut filter: String = ui.data(|d| d.get_temp(filter_id)).unwrap_or_default();
    let was_open: bool = ui.data(|d| d.get_temp(opened_id)).unwrap_or(false);
    let shipped = UiFont::offered();
    let shipped_names: Vec<String> = shipped.iter().map(|f| f.label().to_lowercase()).collect();
    let scan = app.installed_fonts.scan.clone();
    let scanning = app.installed_fonts.is_scanning();
    let current = app.ui_font.clone();
    let missing = matches!(&current, UiFont::Installed(n) if app.installed_fonts.missing.as_deref() == Some(n.as_str()));
    let selected = if missing { crate::i18n::fmt(tl!("{name} (not installed)"), &[("name", current.label())]) } else { current.label().to_owned() };
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width =
        (widgets::text_width(ui, &selected, &font) + 2.0 * ui.spacing().button_padding.x + ui.spacing().icon_width + 8.0).clamp(160.0, ROW_WIDTH);
    let mut picked = None;
    let shown = craft_ui::ComboBox::from_id_salt("interface-font")
        .selected_text(selected.clone())
        .width(width)
        .truncate()
        .height(320.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui_with_header(
            ui,
            |ui| {
                let edit = ui.add(widgets::line(&mut filter).hint_text(tl!("Filter fonts")).desired_width(ROW_WIDTH));
                edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Filter fonts")));
                // The filter has the keyboard as the list opens: type to narrow it.
                if !was_open {
                    edit.request_focus();
                }
                filter.trim().to_lowercase()
            },
            |ui, needle| {
                ui.set_width(ROW_WIDTH);
                let shows = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
                let mut row = |ui: &mut egui::Ui, font: UiFont| {
                    let label = font.label().to_owned();
                    let button = egui::Button::selectable(font == current, label.clone()).truncate();
                    if ui.add(button.min_size(egui::vec2(ROW_WIDTH, 0.0))).on_hover_text(&label).clicked() {
                        picked = Some(font);
                        ui.close();
                    }
                };
                for font in shipped.iter().filter(|f| shows(f.label())) {
                    row(ui, font.clone());
                }
                if !device {
                    return;
                }
                let families: Vec<&str> = scan
                    .as_ref()
                    .map(|s| s.families.iter().map(|f| f.name.as_str()).filter(|n| !shipped_names.contains(&n.to_lowercase()) && shows(n)).collect())
                    .unwrap_or_default();
                let heading = |ui: &mut egui::Ui| {
                    ui.add_space(2.0);
                    ui.separator();
                    ui.label(RichText::new(tl!("Fonts on this device")).font(theme::semibold(11.0)).color(t.text_muted));
                };
                if scan.is_none() && scanning {
                    heading(ui);
                    ui.label(RichText::new(tl!("Scanning fonts…")).font(theme::regular(12.0)).color(t.text_muted));
                } else if !families.is_empty() {
                    heading(ui);
                    for family in families {
                        if let Some(font) = UiFont::installed(family) {
                            row(ui, font);
                        }
                    }
                }
                if scan.as_ref().is_some_and(|s| s.incomplete) {
                    ui.label(RichText::new(tl!("The list may be incomplete.")).font(theme::regular(11.5)).color(t.text_muted));
                }
            },
        );
    let open = shown.inner.is_some();
    shown.response.labelled_by(name).on_hover_text(&selected);
    ui.data_mut(|d| {
        d.insert_temp(filter_id, filter);
        d.insert_temp(opened_id, open);
    });
    if let Some(font) = picked {
        app.ui_font = font;
    }
}

/// Documents and view.
fn card_documents_and_view(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    let mut layout_choice = app.view_defaults.layout;
    let mut continuous = app.view_defaults.continuous;
    let layout_changed = ctx.choice(
        ui,
        t,
        "default-page-display",
        tl!("Default page display"),
        None,
        &mut layout_choice,
        &[(PageLayout::Single, tl!("Single page")), (PageLayout::TwoUp, tl!("Two-page view"))],
    );
    if layout_changed {
        app.view_defaults.layout = layout_choice;
    }
    let continuous_changed = ctx.checkbox(ui, &mut continuous, tl!("Continuous scrolling"), t).changed();
    if continuous_changed {
        app.view_defaults.continuous = continuous;
    }
    let mut show_page_gaps = app.view_defaults.show_page_gaps;
    let gaps_changed = ctx.checkbox(ui, &mut show_page_gaps, tl!("Show gaps between pages"), t).changed();
    if gaps_changed {
        app.view_defaults.show_page_gaps = show_page_gaps;
    }
    ctx.label_secondary(ui, tl!("Hide gaps to join page edges. Margins inside the PDF remain unchanged."), t);
    ctx.checkbox(ui, &mut app.view_defaults.full_screen_fill, tl!("Full screen fills the screen with one page at a time"), t);
    ctx.label_secondary(ui, tl!("Turn off to keep the page display, such as continuous scrolling, in full screen."), t);
    ctx.checkbox(ui, &mut app.full_screen_escape_exits, tl!("Esc leaves full screen"), t);
    ctx.label_secondary(ui, tl!("Turn off so that only Ctrl+L (⌘L on macOS) leaves full screen, as for a kiosk display."), t);
    ui.add_space(6.0);

    let mut fit = app.view_defaults.fit;
    let fits = [(Fit::Width, tl!("Fit to width")), (Fit::Page, tl!("Zoom to page level")), (Fit::None, tl!("Custom"))];
    #[cfg(test)]
    ctx.recorded.extend(fits.iter().map(|(_, text)| (*text).to_owned()));
    let fit_matches: usize = fits.iter().map(|(_, text)| find_match_ranges(text, ctx.query).len()).sum();
    ctx.total_matches += fit_matches;
    let (fit_changed, zoom_changed, fit_resp) = ctx.setting(
        ui,
        t,
        tl!("Default zoom"),
        Some(tl!("Used when a PDF doesn't ask for a layout or zoom. Continuous scrolling never snaps between pages.")),
        |ui, name| {
            ui.horizontal(|ui| {
                let options: Vec<(Fit, &str)> = fits.iter().map(|(v, text)| (*v, *text)).collect();
                let (fit_changed, resp) = choice_box(ui, "default-zoom", name, &mut fit, &options);
                let mut percent = app.view_defaults.zoom * 100.0;
                let zoom_changed =
                    ui.add(egui::DragValue::new(&mut percent).range(8.0..=6400.0).max_decimals(0).suffix("%")).labelled_by(name).changed();
                if zoom_changed {
                    (app.view_defaults.fit, app.view_defaults.zoom) = (Fit::None, percent / 100.0);
                }
                (fit_changed, zoom_changed, resp)
            })
            .inner
        },
    );
    ctx.scroll_if_first_match(&fit_resp, fit_matches);
    ctx.reached(&fit_resp, &fits.map(|(_, text)| text));
    if fit_changed {
        app.view_defaults.fit = fit;
    }
    let always_changed = ctx.checkbox(ui, &mut app.always_default_view, tl!("Always use my default zoom and page layout"), t).changed();

    let changes = ViewPrefChanges {
        always_reset: always_changed,
        layout: layout_changed,
        continuous: continuous_changed,
        gaps: gaps_changed,
        fit: fit_changed,
        zoom: zoom_changed,
    };
    if app.always_default_view && (always_changed || layout_changed || continuous_changed || gaps_changed || fit_changed || zoom_changed) {
        let defaults = app.view_defaults;
        for view in &mut app.views {
            apply_view_pref_changes(view, &defaults, changes);
        }
    } else if let Some(i) = app.active {
        let defaults = app.view_defaults;
        if let Some(view) = app.views.get_mut(i) {
            apply_view_pref_changes(view, &defaults, ViewPrefChanges { always_reset: false, ..changes });
        }
    }
    ctx.checkbox(ui, &mut app.text_links, tl!("Open web and email addresses written in the page text"), t);
    ctx.label_secondary(ui, tl!("Only web (http, https) and email addresses open, and PiDF asks first, as for other links."), t);
    ui.add_space(6.0);

    ctx.choice(
        ui,
        t,
        "units",
        tl!("Units"),
        Some(tl!("For page sizes and margins.")),
        &mut app.units,
        &[
            (Unit::Inches, Unit::Inches.label()),
            (Unit::Millimetres, Unit::Millimetres.label()),
            (Unit::Centimetres, Unit::Centimetres.label()),
            (Unit::Points, Unit::Points.label()),
        ],
    );
    ui.add_space(4.0);
    reference_preview(ui, app, t, ctx);
    ui.add_space(6.0);
    scrolling(ui, app, t, ctx);
}

/// Reference preview: every setting of the preview a link (or a reference the text names) shows,
/// together under one heading, set in with a line down its left side.
fn reference_preview(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.heading(ui, tl!("Reference preview"), t);
    let group = egui::Frame::NONE.inner_margin(egui::Margin { left: 14, right: 0, top: 2, bottom: 2 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ctx.checkbox(ui, &mut app.link_preview_hover, tl!("Show a reference preview when the pointer rests on a link"), t);
        ui.add_space(4.0);
        let sizes: Vec<(u16, String)> = crate::canvas::link_peek::PREVIEW_SIZES.iter().map(|p| (*p, format!("{p}%"))).collect();
        ctx.choice_dynamic(
            ui,
            t,
            "reference-preview-size",
            tl!("Reference preview size"),
            Some(tl!("How large the preview a right-click on a link shows is: 100% draws it at the page's zoom.")),
            &mut app.link_preview_size,
            &sizes,
        );
        ctx.checkbox(ui, &mut app.inferred_previews, tl!("Also preview references the text names without a link (inferred)"), t);
    });
    let r = group.response.rect;
    ui.painter().vline(r.left() + 3.0, r.y_range(), Stroke::new(2.0, t.border));
}

/// The scroll speed and the middle button's direction, in Documents and view.
fn scrolling(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.choice(
        ui,
        t,
        "scroll-speed",
        tl!("Scroll speed (mouse wheel and arrow keys)"),
        None,
        &mut app.scroll_speed,
        &[
            (ScrollSpeed::Slow, tl_ctx!("scroll speed", ScrollSpeed::Slow.label())),
            (ScrollSpeed::Normal, tl_ctx!("scroll speed", ScrollSpeed::Normal.label())),
            (ScrollSpeed::Fast, tl_ctx!("scroll speed", ScrollSpeed::Fast.label())),
        ],
    );
    ctx.checkbox(ui, &mut app.invert_middle_drag, tl!("Invert middle-button drag"), t);
    ctx.label_secondary(ui, tl!("Panning or auto-scrolling with the middle (wheel) button moves the page the other way."), t);
}

/// Comment: the name new comments carry and their hover previews.
fn card_identity(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.setting(ui, t, tl!("Name on new comments"), None, |ui, name| {
        ui.add(crate::widgets::line(&mut app.comment_prefs.author).desired_width(240.0).char_limit(crate::MAX_AUTHOR_CHARS)).labelled_by(name);
    });
    ctx.checkbox(ui, &mut app.comment_prefs.hide_empty_highlight_hover, tl!("Hide hover previews for highlights without comment text"), t);
}

/// Fill & Sign.
fn card_fill_and_sign(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.checkbox(ui, &mut app.flatten_fill_sign_on_save, tl!("Flatten Fill & Sign when saving"), t);
    ui.add_enabled_ui(!app.flatten_fill_sign_on_save, |ui| {
        ctx.checkbox(ui, &mut app.ask_to_lock_signatures, tl!("Otherwise, ask on the first save after a signature is placed"), t);
    });
    ctx.label_secondary(ui, tl!("Text, marks and signatures become part of the page. Other comments stay editable."), t);
    ui.add_space(8.0);
    date_format(ui, app, t, ctx);
}

/// JavaScript.
fn card_javascript(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    let mut on = app.session.javascript();
    if ctx.checkbox(ui, &mut on, tl!("Enable Acrobat JavaScript"), t).changed() {
        app.session.set_javascript(on);
    }
    ctx.label_secondary(
        ui,
        tl!(
            "Scripts run in a sandbox without file or network access. A script that asks to open a web page needs your permission first. With JavaScript off, Acrobat's standard format, validate and calculate functions still work."
        ),
        t,
    );
}

/// Customisation: theme files, layout presets and reading colours.
fn card_customisation(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    super::customize_section::theme_file_section(ui, app, t, ctx);
    ui.add_space(10.0);
    super::customize_section::presets_section(ui, app, t, ctx);
    ui.add_space(10.0);
    reading_colours_section(ui, app, t, ctx);
}

/// Preferences dialog buttons: OK on the right. Returns true to close.
pub(crate) fn preferences_buttons(ui: &mut egui::Ui) -> bool {
    ui.add_space(10.0);
    let mut close = false;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::pill_button(ui, tl!("OK"), true).clicked() {
                close = true;
            }
        });
    });
    close
}

#[derive(Clone, Copy, Default)]
struct ViewPrefChanges {
    always_reset: bool,
    layout: bool,
    continuous: bool,
    gaps: bool,
    fit: bool,
    zoom: bool,
}

fn apply_view_pref_changes(view: &mut crate::DocView, defaults: &ViewDefaults, changes: ViewPrefChanges) {
    if changes.always_reset || changes.gaps {
        view.set_page_gaps(defaults.show_page_gaps);
    }
    if let Some(saved) = view.saved_display_mut() {
        if changes.always_reset || changes.layout {
            saved.layout = defaults.layout;
        }
        if changes.always_reset || changes.continuous {
            saved.continuous = defaults.continuous;
        }
        if changes.always_reset || changes.fit {
            saved.fit = defaults.fit;
            if defaults.fit == Fit::None {
                saved.zoom = defaults.zoom;
            }
        }
        if changes.zoom {
            saved.fit = Fit::None;
            saved.zoom = defaults.zoom;
        }
    } else {
        if changes.always_reset || (changes.layout && changes.continuous) {
            view.set_display(defaults.layout, defaults.continuous);
        } else {
            if changes.layout {
                view.set_layout(defaults.layout);
            }
            if changes.continuous {
                view.set_continuous(defaults.continuous);
            }
        }
        if changes.always_reset || changes.fit {
            match defaults.fit {
                Fit::None => view.set_zoom(defaults.zoom),
                fit if view.fit != fit => view.set_fit(fit),
                _ => {}
            }
        }
        if changes.zoom {
            view.set_zoom(defaults.zoom);
        }
    }
}

/// Fill & Sign date pattern and date language picker.
fn date_format(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    use pidf_engine::dates::{DATE_FORMATS, DATE_LANGUAGES, MAX_DATE_FORMAT_CHARS};
    ctx.label(ui, tl!("Date format"), theme::semibold(12.5), t.text);
    let sample = |app: &PiDFApp, f: &str| format!("{}   {f}", app.date_text(Some(f)).unwrap_or_default());
    // Each as a setting row, the control at the right, so the rows fit the dialog's width.
    let current = app.session.date_format().to_string();
    let selected = if DATE_FORMATS.contains(&current.as_str()) { sample(app, &current) } else { tl!("Custom").to_string() };
    ctx.setting(ui, t, tl!("Fill & Sign dates"), None, |ui, name| {
        craft_ui::ComboBox::from_id_salt("date-format")
            .selected_text(selected)
            .width(240.0)
            .show_ui(ui, |ui| {
                for f in DATE_FORMATS {
                    if ui.selectable_label(current == f, sample(app, f)).clicked() && app.session.set_date_format(f).is_ok() {
                        app.date_format_draft = None;
                        ui.close();
                    }
                }
            })
            .response
            .labelled_by(name);
    });
    let mut text = app.date_format_draft.clone().unwrap_or_else(|| app.session.date_format().to_string());
    let edit = ctx.setting(ui, t, tl!("Pattern"), None, |ui, name| {
        ui.add(egui::TextEdit::singleline(&mut text).desired_width(160.0).char_limit(MAX_DATE_FORMAT_CHARS)).labelled_by(name)
    });
    if edit.changed() {
        let _ = app.session.set_date_format(&text);
        app.date_format_draft = Some(text.clone());
    }
    if !edit.has_focus() && pidf_engine::dates::check_date_format(&text).is_ok() {
        app.date_format_draft = None;
    }
    match app.date_text(Some(&text)) {
        Ok(today) => {
            let today_str = crate::i18n::fmt(tl!("Today: {date}"), &[("date", &today)]);
            ctx.secondary_dynamic(ui, &today_str, t);
        }
        Err(e) => {
            ctx.label_dynamic(ui, &e, theme::regular(13.0), Color32::from_rgb(0xD1, 0x3B, 0x3B));
        }
    };
    let bad = app.date_text(None).map(|today| pidf_engine::dates::unwritable(&today)).unwrap_or_default();
    if !bad.is_empty() {
        let bad_msg = crate::i18n::fmt(
            tl!("{chars} can't be written into the PDF yet: Fill & Sign text is Western European only. Pick a numeric format such as dd.mm.yyyy."),
            &[("chars", &bad)],
        );
        ctx.label_dynamic(ui, &bad_msg, theme::regular(13.0), Color32::from_rgb(0xD1, 0x3B, 0x3B));
    }
    let (follow, selected, current, names) = {
        let drawable = |text: &str| picker_text_is_drawable(ui, text);
        let interface = crate::i18n::current().picker_name(drawable);
        let follow = crate::i18n::fmt(tl!("Same as interface ({language})"), &[("language", interface)]);
        let current = app.session.date_language().map(str::to_string);
        let selected = DATE_LANGUAGES
            .iter()
            .find(|l| current.as_deref() == Some(l.code))
            .map_or_else(|| follow.clone(), |l| date_language_picker_name(l, drawable).to_string());
        let names = DATE_LANGUAGES.iter().map(|l| (l, date_language_picker_name(l, drawable))).collect::<Vec<_>>();
        (follow, selected, current, names)
    };
    ctx.setting(ui, t, tl!("Language"), None, |ui, name| {
        craft_ui::ComboBox::from_id_salt("date-language")
            .selected_text(selected)
            .width(240.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), follow).clicked() && app.session.set_date_language(None).is_ok() {
                    ui.close();
                }
                for (l, name) in &names {
                    if ui.selectable_label(current.as_deref() == Some(l.code), *name).clicked() && app.session.set_date_language(Some(l.code)).is_ok()
                    {
                        ui.close();
                    }
                }
            })
            .response
            .labelled_by(name);
    });
    let date_help = crate::i18n::fmt(
        tl!(
            "yyyy or yy year · m or mm month · mmm or mmmm month name · d or dd day · ddd or dddd weekday. H, h, M, s and t are time letters and can't be used on their own: put {escape} before a letter to show it as is."
        ),
        &[("escape", "\\")],
    );
    ctx.secondary_dynamic(ui, &date_help, t);
}

/// Reading colours settings: presets, preview and custom replacement options.
fn reading_colours_section(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.label(ui, tl!("Reading colours"), theme::semibold(13.0), t.text);
    let mode = app.reading_colors.mode_name();
    let presets = [
        ("off", "Off", pidf_render::ReadingColors::default()),
        ("dark", "Dark mode", pidf_render::ReadingColors::dark(app.dark_gamma)),
        ("black-on-white", "Black on white", pidf_render::ReadingColors::BLACK_ON_WHITE),
        ("white-on-black", "White on black", pidf_render::ReadingColors::WHITE_ON_BLACK),
        ("yellow-on-black", "Yellow on black", pidf_render::ReadingColors::YELLOW_ON_BLACK),
        ("green-on-black", "Green on black", pidf_render::ReadingColors::GREEN_ON_BLACK),
    ];
    // As many swatches to a row as fit: a wrapping row doesn't wrap the swatches' own columns,
    // so the last ones would run past the settings' edge.
    let gap = ui.spacing().item_spacing.x;
    let per_row = ((ui.available_width() + gap) / (100.0 + gap)).floor().max(1.0) as usize;
    for row in presets.chunks(per_row) {
        ui.horizontal(|ui| {
            for &(name, label, colors) in row {
                let params = colors.params.unwrap_or(pidf_render::ReadingParams {
                    text: [0, 0, 0],
                    background: [255, 255, 255],
                    only_black: false,
                    line_art: true,
                    gamma: None,
                });
                ui.vertical(|ui| {
                    ui.set_width(100.0);
                    let sample = RichText::new("Aa").size(20.0).color(Color32::from_rgb(params.text[0], params.text[1], params.text[2]));
                    let button = egui::Button::new(sample)
                        .fill(Color32::from_rgb(params.background[0], params.background[1], params.background[2]))
                        .min_size(vec2(90.0, 40.0))
                        .stroke(Stroke::new(if mode == name { 2.0 } else { 1.0 }, if mode == name { t.accent } else { t.border }));
                    let response = ui.add(button);
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, mode == name, tl!(label)));
                    if response.clicked() {
                        app.set_reading_colors(colors);
                    }
                    ctx.label(ui, tl!(label), theme::regular(12.0), t.text);
                });
            }
        });
    }
    ui.add_space(4.0);
    if mode == "dark" {
        ui.horizontal(|ui| {
            let label = ctx.label_primary(ui, tl!("Gamma"), t);
            let (lo, hi) = pidf_render::DARK_GAMMA_RANGE;
            let mut gamma = f32::from(app.dark_gamma) / 100.0;
            let slider = egui::Slider::new(&mut gamma, f32::from(lo) / 100.0..=f32::from(hi) / 100.0).step_by(0.05).fixed_decimals(2);
            if ui.add(slider).labelled_by(label.id).changed() {
                // Within the slider's range, so hundredths fit a u16.
                app.set_dark_gamma((gamma * 100.0).round() as u16);
            }
        });
        ctx.label_secondary(
            ui,
            tl!("Text and drawings turn light on a dark page and keep their hues; pictures keep their own colours. A higher gamma makes text bolder and brighter, a lower one thinner and dimmer."),
            t,
        );
    }
    if let Some(params) = app.reading_colors.params {
        let text = Color32::from_rgb(params.text[0], params.text[1], params.text[2]);
        let background = Color32::from_rgb(params.background[0], params.background[1], params.background[2]);
        egui::Frame::new().fill(background).inner_margin(12.0).corner_radius(CornerRadius::same(6)).show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 24.0).max(0.0));
            ctx.label(ui, tl!("Reading colours"), theme::semibold(16.0), text);
            ctx.label(ui, tl!("Colours are remapped while rendering; the document itself never changes."), theme::regular(13.0), text);
        });
    } else {
        ctx.label_primary(ui, tl!("Original"), t);
    }
    egui::CollapsingHeader::new(tl!("Custom")).default_open(mode == "custom").show(ui, |ui| {
        let mut colors = if app.reading_colors.params.is_some() { app.reading_colors } else { pidf_render::ReadingColors::BLACK_ON_WHITE };
        let mut changed = false;
        if let Some(params) = colors.params.as_mut() {
            ui.horizontal(|ui| {
                let text = ctx.label_primary(ui, tl!("Text"), t);
                changed |= ui.color_edit_button_srgb(&mut params.text).labelled_by(text.id).changed();
                let background = ctx.label_primary(ui, tl!("Page background"), t);
                changed |= ui.color_edit_button_srgb(&mut params.background).labelled_by(background.id).changed();
            });
            changed |= ctx.checkbox(ui, &mut params.only_black, tl!("Only change the colour of black text or line art"), t).changed();
            changed |= ctx.checkbox(ui, &mut params.line_art, tl!("Change the colour of line art as well as text"), t).changed();
        }
        if changed {
            app.set_reading_colors(colors);
        }
    });
    ctx.label_secondary(ui, tl!("Colours are remapped while rendering; the document itself never changes."), t);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draw `tab` once, as Preferences does, and return the texts it drew through the search.
    fn drawn_texts(tab: PrefTab, setup: impl Fn(&mut PiDFApp)) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut app = PiDFApp::new();
        app.set_option("language", "en").expect("English");
        setup(&mut app);
        let mut recorded = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let t = Tokens::get(ui.ctx());
            let mut search = PrefSearchContext::new("", false);
            tab_content(tab, ui, &mut app, &t, &mut search);
            recorded = std::mem::take(&mut search.recorded);
        });
        // Nothing is drawn: the font atlas this pass made goes unused.
        out.textures_delta.clear();
        recorded
    }

    /// Every text a tab draws through the search is in its search index, so the search finds it
    /// from any tab and opens the right one. Texts made up while drawing go through the `dynamic`
    /// methods and aren't indexed.
    #[test]
    fn every_text_a_tab_shows_is_in_its_search_index() {
        for tab in PrefTab::ALL {
            // With and without the settings that show more: reading colours in dark mode, a theme file.
            for dark in [false, true] {
                let texts = drawn_texts(tab, |app| {
                    if dark {
                        app.set_reading_colors(pidf_render::ReadingColors::dark(app.dark_gamma));
                    }
                });
                assert!(!texts.is_empty(), "{tab:?} draws settings");
                let index = tab.search_index();
                for text in &texts {
                    assert!(index.contains(&text.as_str()), "{tab:?} shows {text:?}, which its search index lacks");
                }
            }
        }
    }

    /// A query finds a setting in another tab, lists it with its tab, and choosing it shows that
    /// tab: Units is in Documents and view.
    #[test]
    fn the_search_lists_a_setting_with_its_tab() {
        let results = search_results("units");
        assert_eq!(results.first(), Some(&(PrefTab::Documents, "Units")));
        assert!(search_results("JavaScript").iter().any(|(tab, _)| *tab == PrefTab::JavaScript));
        assert!(search_results("reading colours").iter().all(|(tab, _)| *tab == PrefTab::Customisation));
        assert!(search_results("no such setting anywhere").is_empty());
        assert!(search_results("e").len() <= MAX_RESULTS);
        // A word in many settings still lists every tab it is in.
        let tabs: Vec<PrefTab> = search_results("page").iter().map(|(tab, _)| *tab).collect();
        for tab in [PrefTab::General, PrefTab::Documents, PrefTab::Customisation] {
            assert!(tabs.contains(&tab), "{tab:?} in {tabs:?}");
        }
    }

    /// Built-in themes keep their card shade; a theme file's cards are its checked `card`.
    #[test]
    fn preference_cards_use_a_theme_files_checked_card_colour() {
        for kind in [ThemeKind::Light, ThemeKind::Dark] {
            let built_in = Tokens::for_kind(kind);
            assert_ne!(preference_card_fill(&built_in), built_in.card, "{kind:?} keeps its own shade");
        }
        let theme =
            pidf_ui_common::theme::parse("version = 1\nname = \"x\"\nbase = \"light\"\n[colors]\ncard = \"#FFF4DF\"\n").unwrap().resolve().unwrap();
        let t = Tokens::from_theme(&theme);
        assert_eq!(preference_card_fill(&t), Color32::from_rgb(0xFF, 0xF4, 0xDF));
    }

    #[test]
    fn test_find_match_ranges_case_insensitive() {
        let text = "Hide hover previews for highlights without comment text";
        let ranges = find_match_ranges(text, "hide hover");
        assert_eq!(ranges, vec![(0, 10)]);
        assert_eq!(text.get(ranges[0].0..ranges[0].1), Some("Hide hover"));

        let text2 = "Highlight fields and highlight text";
        let ranges2 = find_match_ranges(text2, "highlight");
        assert_eq!(ranges2.len(), 2);
        assert_eq!(text2.get(ranges2[0].0..ranges2[0].1), Some("Highlight"));
        assert_eq!(text2.get(ranges2[1].0..ranges2[1].1), Some("highlight"));

        let ranges3 = find_match_ranges(text, "not found");
        assert!(ranges3.is_empty());

        let ranges4 = find_match_ranges(text, "");
        assert!(ranges4.is_empty());
    }

    #[test]
    fn test_find_match_ranges_turkish_i() {
        let text = "Doldur ve İmzala";
        let ranges = find_match_ranges(text, "imzala");
        assert_eq!(ranges.len(), 1);
        assert_eq!(text.get(ranges[0].0..ranges[0].1), Some("İmzala"));

        let ranges2 = find_match_ranges(text, "İMZALA");
        assert_eq!(ranges2.len(), 1);
        assert_eq!(text.get(ranges2[0].0..ranges2[0].1), Some("İmzala"));

        let text2 = "Doldur ve imzala";
        let ranges3 = find_match_ranges(text2, "İmzala");
        assert_eq!(ranges3.len(), 1);
        assert_eq!(text2.get(ranges3[0].0..ranges3[0].1), Some("imzala"));

        let ranges4 = find_match_ranges(text, "ımzala");
        assert_eq!(ranges4.len(), 1);
        assert_eq!(text.get(ranges4[0].0..ranges4[0].1), Some("İmzala"));
    }
}
