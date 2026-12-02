//! Help ▸ About: PdfCraft and its links, the people who made it, and the AI models credited with its commits.

use std::borrow::Cow;

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection, SelectionChange};
use craft::theme::{Mode, TypeRole};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, Entry, Gap, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing,
};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, FieldRefusal, StackDialog, dialog_id};
use craft::ui::display::{Picture, PictureSize, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow, ThumbSize};
use craft::ui::patterns::form_dialogs::{AboutImage, AboutInfo, AboutLink, AboutTab, Contributor, Credits};
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::{Env, in_room};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use egui::Ui;
use serde_json::{Value, json};

use crate::PdfCraftApp;

/// The room every page has, so the window keeps its size from page to page.
const PAGE: egui::Vec2 = egui::vec2(460.0, 340.0);

/// The ArtCraft mark, unmodified (AGENTS.md §1.2); the framework draws it through its SVG picture.
const MARK: &[u8] = include_bytes!("../../../../docs/brand/artcraft-mark.svg");
/// The ArtCraft wordmark for a light theme.
const LOGO: &[u8] = include_bytes!("../../../../docs/brand/artcraft-logo.svg");
/// The ArtCraft wordmark for a dark theme, which the light one would not read on.
const LOGO_WHITE: &[u8] = include_bytes!("../../../../docs/brand/artcraft-logo-white.svg");

/// What the About tab shows: PdfCraft's name, blurb and version, the ArtCraft brand, and the community links.
fn info() -> AboutInfo {
    let info = AboutInfo::new(
        "PdfCraft",
        tl!("A clean-room, open-source PDF application written in Rust. MIT OR Apache-2.0."),
        pdfcraft_engine::build_info::version(),
    )
    .mark(AboutImage::svg("ArtCraft", MARK))
    .part_of(AboutImage::svg("ArtCraft", LOGO).dark(LOGO_WHITE))
    .built_with("Rendering: hayro (bootstrap) · UI: egui · Icons: Lucide (ISC) · Fonts: Inter, JetBrains Mono, Dancing Script (OFL)");
    info.links(pdfcraft_engine::links::LINKS.iter().enumerate().map(|(i, l)| {
        let label = if i == 0 { tl!("Join our Discord") } else { tl!(l.label) };
        AboutLink::new(label.to_string(), l.url).icon(IconId::new(l.icon))
    }))
}

/// The rows a page's list shows before it scrolls: about the page's height.
const CONTRIBUTORS: u16 = 10;
const MODELS: u16 = 8;

/// The pages, in the strip's order, with the names automation uses.
const TABS: [(AboutTab, &str, &str); 3] =
    [(AboutTab::About, "about", "About"), (AboutTab::Contributors, "contributors", "Contributors"), (AboutTab::Models, "models", "Models")];

/// What the contributors are sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Sort {
    Commits,
    PullRequests,
    Name,
    First,
}

/// Rows keyed by their position.
struct Rows(usize);

impl DisplayOrder<usize> for Rows {
    fn len(&self) -> usize {
        self.0
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0).then_some(*key)
    }

    fn text(&self, _: usize) -> Option<Cow<'_, str>> {
        None
    }
}

impl ItemSource<usize> for Rows {}

/// The About window.
pub(crate) struct AboutDialog {
    id: DialogId,
    info: AboutInfo,
    credits: Credits,
    tab: AboutTab,
    sort: Sort,
    open: bool,
    /// The link the user activated, until the app takes it.
    link: Option<String>,
}

/// The name a contributor asked to be shown by, else the account's.
fn name(contributor: &Contributor) -> Cow<'_, str> {
    match &contributor.display_name {
        Some(name) => Cow::Borrowed(name),
        None => Cow::Owned(format!("@{}", contributor.login)),
    }
}

/// The positions of `contributors` in the order `sort` gives.
fn order(contributors: &[Contributor], sort: Sort) -> Vec<usize> {
    let mut order: Vec<usize> = (0..contributors.len()).collect();
    let by = |at: &usize| &contributors[*at];
    match sort {
        Sort::Commits => order.sort_by_key(|at| std::cmp::Reverse(by(at).commits)),
        Sort::PullRequests => order.sort_by_key(|at| std::cmp::Reverse(by(at).prs)),
        Sort::Name => order.sort_by_key(|at| name(by(at)).trim_start_matches('@').to_lowercase()),
        Sort::First => order.sort_by(|a, b| by(a).first_commit.cmp(&by(b).first_commit)),
    }
    order
}

fn commits(n: u64) -> String {
    crate::i18n::trn(crate::i18n::current(), n, "{n} commit", "{n} commits")
}

/// Shows `lines` rows wider than the page by their own inset, so their icons start on the page's edge.
fn wide<R>(ui: &mut Ui, lines: usize, rows: impl FnOnce(&mut Ui) -> R) -> R {
    let env = Env::of(ui);
    let room = ui.allocate_exact_size(egui::vec2(PAGE.x, lines as f32 * env.tokens.size.control.md), egui::Sense::hover()).0;
    let room = room.expand2(egui::vec2(env.tokens.space.pad.control, 0.0));
    // A child of its own: the rows' inset moves nothing under them.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(room));
    in_room(&mut child, room, rows)
}

/// Room between the blocks of a page.
fn gap(ui: &mut Ui, blocks: bool) {
    let gap = Env::of(ui).tokens.space.gap;
    ui.add_space(if blocks { gap.section } else { gap.inline });
}

impl AboutDialog {
    /// The window on `tab`.
    fn new(tab: AboutTab) -> Self {
        let credits = crate::credits_data::credits();
        AboutDialog { id: dialog_id("help.about"), info: info(), credits, tab, sort: Sort::Commits, open: true, link: None }
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let shown = TABS.iter().position(|(tab, ..)| *tab == self.tab).unwrap_or(0);
        let out = TabStrip::new(tl!("About PdfCraft")).kind(TabKind::Text).shown(shown).natural_height(true).show_items(
            ui,
            &Rows(TABS.len()),
            &mut |at, _| Tab::new(tl!(TABS[*at % TABS.len()].2)),
        );
        for event in out.response.events {
            if let CollectionEvent::Selection(SelectionChange::Set(keys)) = event
                && let Some((tab, ..)) = keys.last().and_then(|at| TABS.get(*at))
            {
                self.tab = *tab;
            }
        }
    }

    /// The mark, name and version, what PdfCraft is, and where to find it.
    fn about(&mut self, ui: &mut Ui) {
        let dark = Env::of(ui).view().mode() == Mode::Dark;
        let Self { info, link, .. } = self;
        Row::new().gap(Gap::Section).show(ui, |ui, _| {
            if let Some(mark) = &info.mark {
                Picture::svg(mark.label.clone(), mark.svg).extent(PictureSize::Thumb(ThumbSize::Large)).show(ui);
            }
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                Text::new(info.app_name.clone()).role(TypeRole::Heading).show(ui);
                let version = crate::i18n::fmt(tl!("Version {version}"), &[("version", info.version.as_str())]);
                Text::new(version).shade(Shade::Muted).show(ui);
            });
        });
        gap(ui, true);
        Text::new(info.blurb.clone()).show(ui);
        gap(ui, false);
        let out = wide(ui, info.links.len(), |ui| {
            List::<usize>::new(tl!("Links").to_owned())
                .natural_height(true)
                .select(SelectMode::Single)
                .activate(ActivateOn::Click)
                .selection(Bind::given(Selection::default()))
                .show_items(ui, &Rows(info.links.len()), &mut |at, _| match info.links.get(*at) {
                    Some(item) => {
                        let row = ListRow::new(item.label.clone()).tooltip(item.url.clone());
                        if let Some(icon) = &item.icon { row.icon(IconSpec::svg(icon.clone())) } else { row }
                    }
                    None => ListRow::spacer(),
                })
        });
        for event in out.events {
            if let CollectionEvent::Activate(at) = event {
                *link = info.links.get(at).map(|item| item.url.clone());
            }
        }
        gap(ui, true);
        if let Some(logo) = &info.part_of {
            let svg = if dark { logo.dark.unwrap_or(logo.svg) } else { logo.svg };
            Row::new().show(ui, |ui, _| {
                Text::new(tl!("Part of")).shade(Shade::Muted).show(ui);
                Picture::svg(logo.label.clone(), svg).show(ui);
            });
            gap(ui, false);
        }
        Text::new(info.built_with.clone()).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
    }

    /// Everyone who contributed, with what they did; a click opens their profile.
    fn contributors(&mut self, ui: &mut Ui) {
        let Self { credits, sort, link, .. } = self;
        let list = &credits.contributors;
        if list.is_empty() {
            Text::new(tl!("No contributor data was built into this copy.")).shade(Shade::Muted).show(ui);
            return;
        }
        let sorts = [
            Entry::new(Sort::Commits, tl!("Most commits")),
            Entry::new(Sort::PullRequests, tl!("Most pull requests")),
            Entry::new(Sort::Name, tl!("Name (A–Z)")),
            Entry::new(Sort::First, tl!("First commit")),
        ];
        let total = crate::i18n::fmt(
            tl!("{contributors} contributors · {commits} commits"),
            &[("contributors", &list.len().to_string()), ("commits", &credits.total_commits.to_string())],
        );
        Row::new().show(ui, |ui, _| {
            Select::new(tl!("Sort"), Bind::bound(&mut *sort), &sorts).show(ui);
            Text::new(total.clone()).shade(Shade::Muted).show(ui);
        });
        gap(ui, false);
        let order = order(list, *sort);
        let pull_requests = *sort == Sort::PullRequests;
        let figure = |person: &Contributor| {
            if pull_requests { crate::i18n::trn(crate::i18n::current(), person.prs, "{n} PR", "{n} PRs") } else { commits(person.commits) }
        };
        let out = List::<usize>::new(tl!("Contributors").to_owned())
            .sizing(Sizing::FillWidth)
            .max_rows(CONTRIBUTORS)
            .select(SelectMode::Single)
            .activate(ActivateOn::Click)
            .selection(Bind::given(Selection::default()))
            .show_items(ui, &Rows(order.len()), &mut |at, _| match order.get(*at).and_then(|at| list.get(*at)) {
                Some(person) => ListRow::new(name(person).into_owned())
                    .icon(IconSpec::svg(IconId::new("user-round")))
                    .trailing(figure(person))
                    .tooltip(format!("@{} · +{} −{}", person.login, person.lines_added, person.lines_deleted)),
                None => ListRow::spacer(),
            });
        for event in out.events {
            if let CollectionEvent::Activate(at) = event {
                *link = order.get(at).and_then(|at| list.get(*at)).and_then(|person| person.profile.as_deref()).map(str::to_owned);
            }
        }
    }

    /// The AI models credited with commits, the most first.
    fn models(&self, ui: &mut Ui) {
        let models = &self.credits.models;
        if models.is_empty() {
            Text::new(tl!("No model credits were built into this copy.")).shade(Shade::Muted).show(ui);
            return;
        }
        let total = self.credits.total_commits.max(1);
        let rows: Vec<(String, String, String)> = models
            .iter()
            .map(|model| {
                let title = format!("{} {}", model.model, model.version).trim().to_owned();
                let share = (model.commits as f64 / total as f64 * 100.0).round();
                let share = if share < 1.0 { "<1 %".to_owned() } else { format!("{share} %") };
                (title, model.company.to_string(), format!("{} · {share}", commits(model.commits)))
            })
            .collect();
        List::<usize>::new(tl!("Models").to_owned())
            .sizing(Sizing::FillWidth)
            .max_rows(MODELS)
            .selection(Bind::given(Selection::default()))
            .show_items(ui, &Rows(rows.len()), &mut |at, _| match rows.get(*at) {
                Some((title, company, share)) => ListRow::new(title.clone()).detail(company.clone()).trailing(share.clone()),
                None => ListRow::spacer(),
            });
    }
}

impl StackDialog for AboutDialog {
    type Result = ();

    fn confirm(&mut self, _: &egui::Context) -> Option<()> {
        Some(())
    }

    fn json_fields(&self) -> Option<Value> {
        let name = TABS.iter().find(|(tab, ..)| *tab == self.tab).map_or("about", |(_, name, _)| name);
        Some(json!({ "tab": name }))
    }

    fn set_json_field(&mut self, _: &egui::Context, field: &str, value: Value) -> Result<(), String> {
        if field != "tab" {
            return Err(FieldRefusal::Unknown.message(field));
        }
        let Some((tab, ..)) = TABS.iter().find(|(_, name, _)| value.as_str() == Some(name)) else {
            return Err(FieldRefusal::Rejects(&value).message(field));
        };
        self.tab = *tab;
        Ok(())
    }

    fn id(&self) -> DialogId {
        self.id
    }

    fn key(&self) -> Option<&str> {
        Some("help.about")
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut open = self.open;
        let shown = Dialog::new(tl!("About PdfCraft"))
            .opened(Bind::bound(&mut open))
            .collection_body()
            .close_on_enter(true)
            .buttons([FooterButton::new(tl!("OK"), DialogRole::Accept)])
            .show(ui, |ui, _| {
                self.tabs(ui);
                gap(ui, false);
                let top = ui.allocate_exact_size(egui::vec2(PAGE.x, 0.0), egui::Sense::hover()).0.top();
                match self.tab {
                    AboutTab::Contributors => self.contributors(ui),
                    AboutTab::Models => self.models(ui),
                    _ => self.about(ui),
                }
                ui.add_space((PAGE.y - (ui.min_rect().bottom() - top)).max(0.0));
            });
        self.open = open;
        shown.output.result(|| ())
    }
}

impl PdfCraftApp {
    /// Opens the About window on `tab` (Help ▸ About, `help.about`).
    pub(crate) fn open_about(&mut self, tab: AboutTab) {
        crate::dialogs::host::open(self, AboutDialog::new(tab));
    }

    /// Opens the link the user activated in the About window, the way the `help.*` link commands do.
    pub(crate) fn about_pass(&mut self, _ctx: &egui::Context) {
        let Some(url) = self.dialogs.get_mut::<AboutDialog>().and_then(|about| about.link.take()) else {
            return;
        };
        self.open_url(&url);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn about_community_links_keep_their_icons_and_destinations() {
        let info = super::info();
        assert_eq!(info.links.len(), pdfcraft_engine::links::LINKS.len());
        for (shown, expected) in info.links.iter().zip(pdfcraft_engine::links::LINKS) {
            assert_eq!(shown.url, expected.url);
            assert_eq!(shown.icon, Some(craft::behavior::IconId::new(expected.icon)));
        }
    }
}
