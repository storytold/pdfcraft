//! Preferences: the draft the window edits and the model that applies it to the app.
//!
//! The window is staged: edits stay in the draft until OK or Apply, and Cancel or Escape drops them. The
//! interface language is the one edit shown at once, as a preview; `cancel` installs the saved language again.

use std::sync::{Arc, Mutex};

use craft::behavior::DockSide;
use craft::theme::color::{Rgba, Srgba};
use craft::theme::selection::MotionChoice;
use craft::theme::variant::Tone;
use craft::theme_store::SelectionChange;
use craft::theme_store::ui::AppearancePage;
use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::dialog::DialogHost;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::preferences::{
    GroupSpec, PageSpec, PrefValue, PreferencesDraft, PreferencesLayout, PreferencesMode, PreferencesModel, PreferencesState, PreferencesWindow,
    RowKind, RowSpec,
};
use craft::ui::runtime::env::Label;
use craft::ui::text::TextField;
use craft::window::policy::TitleBarPref;
use egui::Ui;
use pdfcraft_engine::translate::{self, Backend, Settings};

use crate::PdfCraftApp;
use crate::canvas::{Fit, PageDisplay, ViewDefaults};
use crate::colour_picker::PickerHost;
use crate::i18n::{self, Lang};
use crate::scroll_speed::ScrollSpeed;
use crate::state::Mode;
use crate::ui_scale;
use crate::units::Unit;

/// What the open Preferences window keeps between passes; `PdfCraftApp::preferences` holds it while
/// the window is open.
pub struct PreferencesSession {
    state: PreferencesState,
    draft: PrefsDraft,
    selection: SelectionChange,
    /// The dialogs opened from inside the window (the colour picker), run in its own viewport.
    host: DialogHost,
    /// The colours the picker answered, waiting for `Prefs::nested` to write them into the draft.
    answers: Answers,
    /// The AI Integrations page, where the window lets agents in.
    #[cfg(not(target_arch = "wasm32"))]
    agents: Option<AgentsPart>,
}

/// Preferences › AI Integrations: the agent settings, saved apart from the preferences where
/// `pdfcraft-cli mcp` reads them ([`crate::agents`]), and the link's state the page shows.
#[cfg(not(target_arch = "wasm32"))]
struct AgentsPart {
    /// The settings as the page edits them, under [`crate::agents::PAGE`].
    draft: craft::ui::patterns::preferences::SettingsDraft,
    /// The settings last saved.
    saved: crate::agents::AgentPrefs,
    status: craft::automation::agents::AgentLinkStatus,
    mcp_flag: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl AgentsPart {
    fn new((saved, status, mcp_flag): (crate::agents::AgentPrefs, craft::automation::agents::AgentLinkStatus, bool)) -> Self {
        let mut part = Self { draft: Default::default(), saved, status, mcp_flag };
        part.reset();
        part
    }

    /// The draft back to the settings last saved.
    fn reset(&mut self) {
        self.draft.set(crate::agents::PAGE, &crate::agents::prefs_json(&self.saved));
    }

    /// The draft key of PdfCraft's own consent.
    fn connect_key() -> String {
        format!("{}.{}", crate::agents::PAGE, crate::agents::CONNECT_AGENTS)
    }

    /// The settings the draft holds.
    fn edited(&self) -> crate::agents::AgentPrefs {
        match self.draft.get::<serde_json::Value>(crate::agents::PAGE) {
            Some(serde_json::Value::Object(saved)) => crate::agents::AgentPrefs::from_json(&saved),
            _ => self.saved.clone(),
        }
    }

    /// Follows the settings and the link as the window has them now.
    fn refresh(&mut self, app: &PdfCraftApp) {
        let Some((saved, status, mcp_flag)) = app.agents_page_state() else { return };
        if saved != self.saved {
            self.saved = saved;
            self.reset();
        }
        self.status = status;
        self.mcp_flag = mcp_flag;
    }

    /// The page: the framework's Agents page over the draft. With the suite's `AI-MCP` flag the
    /// ArtCraft Launcher's switch decides and the page has none of its own; without it, *Let AI
    /// agents use this window* is PdfCraft's own consent
    /// ([`crate::agents::AgentPrefs::connect_agents`], off by default, as in PhotoCraft) above
    /// Allow Agent Control and Control Port, then the agent folders and the closed-app choice
    /// ([`Self::folder_rows`]). A tick an agent's input or a `--control` run sends is
    /// ignored: only the person grants agents consent. Returns whether the draft changed.
    fn show(&mut self, ui: &mut Ui) -> bool {
        use craft::ui::contract::{Bind, FieldLayout, Props as _, Show as _, ShowContainer as _};
        let mut changed = false;
        if !self.mcp_flag {
            let key = Self::connect_key();
            let on = self.edited().connect_agents;
            let mut next = None;
            let label = tl!("Let AI agents use this window");
            craft::ui::form::Field::new(label).id_salt("connect-agents").layout(FieldLayout::After).show(ui, |ui, _| {
                next = craft::ui::choice::Checkbox::new(Bind::given(on)).show(ui).events.landed().cloned();
            });
            let remote = crate::agent_scope::confined() || self.status.launch_flags;
            if let Some(next) = next.filter(|next| *next != on && !remote) {
                self.draft.set(&key, &next);
                changed = true;
            }
            let hint = tl!("Agents reach the open window through pdfcraft-cli mcp, on the Control Port (0: any free port).");
            craft::ui::display::Text::new(hint).shade(craft::ui::display::Shade::Muted).show(ui);
        }
        let page = craft::automation::ui::agents::AgentsPage::new(crate::agents::PAGE, &mut self.draft, &self.status);
        changed |= page.mcp_flag(self.mcp_flag).show(ui).changed;
        if !self.mcp_flag {
            changed |= self.folder_rows(ui);
        }
        changed
    }

    /// The agent folders and the closed-app choice, which the framework's page shows only with the
    /// suite's `AI-MCP` flag: without it PdfCraft's own consent lets agents into the window, and
    /// they use the same folders. Returns whether the draft changed.
    fn folder_rows(&mut self, ui: &mut Ui) -> bool {
        use craft::control::agents::WhenAppClosed;
        use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
        let env = craft::ui::runtime::env::Env::of(ui);
        let words = env.words::<craft::automation::ui::agents::AgentsWords>();
        let app = env.view().host().map_or("", |host| host.app().name);
        let key = |name: &str| format!("{}.{name}", crate::agents::PAGE);
        let mut changed = false;
        for (name, label) in [("readRoot", &words.read_root), ("writeRoot", &words.write_root)] {
            let folder_key = key(name);
            let request = craft::host::PickRequest::folder("agents");
            let out = craft::ui::patterns::preferences::PathSetting::new(label.clone(), &folder_key, &mut self.draft, request)
                .placeholder(words.none.clone())
                .show(ui);
            changed |= out.changed;
        }
        let closed_key = key("whenAppClosed");
        let current =
            self.draft.get::<String>(&closed_key).and_then(|name| WhenAppClosed::parse(&name)).unwrap_or(self.saved.settings.when_app_closed);
        let choices: Vec<Entry<WhenAppClosed>> = WhenAppClosed::ALL
            .into_iter()
            .map(|choice| {
                let label: Label = match choice {
                    WhenAppClosed::Launch => words.launch.fill(&[("app", app)]).into(),
                    WhenAppClosed::Headless => words.headless.clone(),
                    WhenAppClosed::Error => words.ask.fill(&[("app", app)]).into(),
                };
                Entry::new(choice, label)
            })
            .collect();
        let label: Label = words.when_closed.fill(&[("app", app)]).into();
        let mut picked = None;
        craft::ui::form::Field::new(label.clone()).id_salt("closed").show(ui, |ui, _| {
            picked =
                craft::ui::pickers::Select::new(label.clone(), Bind::given(current), &choices).id_salt("closed").show(ui).events.landed().copied();
        });
        if let Some(picked) = picked.filter(|picked| *picked != current) {
            self.draft.set(&closed_key, &picked.name());
            changed = true;
        }
        changed
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod agents_tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    /// Clicks *Let AI agents use this window* on a fresh page, with an agent's folders in force
    /// (its request or input) or not, and returns whether the draft took the tick.
    fn ticked(by_agent: bool) -> bool {
        let part = AgentsPart::new((crate::agents::AgentPrefs::default(), craft::automation::agents::AgentLinkStatus::default(), false));
        let mut h = egui_kittest::Harness::new_ui_state(
            move |ui, part: &mut AgentsPart| {
                let guard = by_agent.then(crate::agent_scope::deny_all);
                crate::agent_scope::confine(guard.as_ref(), || part.show(ui));
            },
            part,
        );
        PdfCraftApp::install_runtime(&h.ctx);
        h.run();
        h.get_by_label("Let AI agents use this window").click();
        h.run();
        h.state().edited().connect_agents
    }

    // Only the person ticks the consent: the same click sent by an agent leaves it off.
    #[test]
    fn an_agents_click_does_not_tick_connect_agents() {
        assert!(ticked(false), "the person's click ticks it");
        assert!(!ticked(true), "an agent's click is ignored");
    }

    // A window that lets no agents in refuses the agent settings, the last thing an Apply asks for: what went before goes
    // back.
    #[test]
    fn a_refused_apply_leaves_the_app_as_it_was() {
        let wake = craft::host::Wake::none();
        let (intake, _) = craft::platform::open::FileIntake::new(wake.clone());
        let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::EventClipboard::new(|| 0, |_| Ok(0)));
        let watch = craft::platform::watch::FileWatch::new(wake.clone());
        let services = crate::AppServices::new(wake, clipboard, None, None, intake, watch);
        let info = craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" };
        let mut app = PdfCraftApp::with_host(Arc::new(craft::host::Host::builder(info).build()), services);
        let saved = PrefsDraft::from_app(&app);
        let dock = app.dock.clone();

        let mut draft = saved.clone();
        draft.rail_right = !saved.rail_right;
        draft.tools_right = !saved.tools_right;
        draft.date_format = "yyyy.mm.dd".into();
        draft.date_language = Some("es".into());
        let mut agents = AgentsPart::new((crate::agents::AgentPrefs::default(), craft::automation::agents::AgentLinkStatus::default(), false));
        agents.draft.set(&AgentsPart::connect_key(), &true);

        let ctx = egui::Context::default();
        PdfCraftApp::install_runtime(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let (mut selection, mut host, answers) = (SelectionChange::default(), DialogHost::new(), Answers::default());
        let mut prefs = Prefs::new(&mut app, &mut draft, &mut selection, &mut host, &answers, &ctx);
        prefs.agents = Some(&mut agents);
        assert!(prefs.apply().is_err(), "the window lets no agents in");

        assert!(PrefsDraft::from_app(&app) == saved, "every setting is as it was");
        assert_eq!(app.dock.layout(), dock.layout(), "no panel moved");
    }
}

/// Colour answers by row key, filled by the picker's `then` and drained in the same window's pass.
type Answers = Arc<Mutex<Vec<(String, Srgba)>>>;

impl PreferencesSession {
    fn new(app: &PdfCraftApp) -> Self {
        Self {
            state: PreferencesState::default(),
            draft: PrefsDraft::from_app(app),
            selection: SelectionChange::default(),
            host: DialogHost::new(),
            answers: Answers::default(),
            #[cfg(not(target_arch = "wasm32"))]
            agents: app.agents_page_state().map(AgentsPart::new),
        }
    }
}

/// Every setting the window edits, copied from the app when the window opens and applied on OK or Apply.
#[derive(Clone, PartialEq)]
struct PrefsDraft {
    language: String,
    ui_scale: Option<f32>,
    tools_right: bool,
    rail_right: bool,
    /// The view controls sit in a bar above the document, not in the rail.
    controls_top: bool,
    animation: MotionChoice,
    reopen_last_session: bool,
    restore_last_view: bool,
    reload_changed_files: bool,
    update_check_at_start: bool,
    show_secured_notice: bool,
    show_signature_badges: bool,
    recent_limit: usize,
    system_title_bar: bool,
    show_page_edge_shadows: bool,
    reading_colors: pdfcraft_render::ReadingColors,
    // The picker stays editable even when the custom palette currently equals a preset.
    custom_reading_colors: bool,
    /// The custom colours, kept while a preset or Off is chosen so Custom brings them back.
    custom_reading_params: Option<pdfcraft_render::ReadingParams>,
    default_mode: Mode,
    view_defaults: ViewDefaults,
    full_screen_fill: bool,
    full_screen_escape_exits: bool,
    show_form_field_reminder: bool,
    highlight_fields: bool,
    always_default_view: bool,
    text_links: bool,
    selection_footer_percent: u8,
    units: Unit,
    show_page_boxes: bool,
    scroll_speed: ScrollSpeed,
    invert_middle_drag: bool,
    author: String,
    hide_empty_highlight_hover: bool,
    flatten_fill_sign_on_save: bool,
    ask_to_lock_signatures: bool,
    date_format: String,
    date_language: Option<String>,
    javascript: bool,
    translate: Settings,
}

impl PrefsDraft {
    fn from_app(app: &PdfCraftApp) -> Self {
        Self {
            language: app.language.clone(),
            ui_scale: app.ui_scale,
            tools_right: crate::side_panels::tools_on_right(app),
            rail_right: app.rail_side != DockSide::Start,
            controls_top: app.rail_controls_top,
            animation: app.animation_effects,
            reopen_last_session: app.reopen_last_session,
            restore_last_view: app.restore_last_view,
            reload_changed_files: app.reload_changed_files,
            update_check_at_start: app.update_check_at_start,
            show_secured_notice: app.show_secured_notice,
            show_signature_badges: app.show_signature_badges,
            recent_limit: app.recent_limit,
            system_title_bar: app.title_bar_choice == TitleBarPref::System,
            show_page_edge_shadows: app.show_page_edge_shadows,
            reading_colors: app.reading_colors,
            custom_reading_colors: app.reading_colors.mode_name() == "custom",
            custom_reading_params: if app.reading_colors.mode_name() == "custom" { app.reading_colors.params } else { app.custom_reading_colors },
            default_mode: app.default_mode,
            view_defaults: app.view_defaults,
            full_screen_fill: app.full_screen_fill,
            full_screen_escape_exits: app.full_screen_escape_exits,
            show_form_field_reminder: app.show_form_field_reminder,
            highlight_fields: app.highlight_fields,
            always_default_view: app.always_default_view,
            text_links: app.text_links,
            selection_footer_percent: app.selection_footer_percent,
            units: app.units,
            show_page_boxes: app.show_page_boxes,
            scroll_speed: app.scroll_speed,
            invert_middle_drag: app.invert_middle_drag,
            author: app.comment_prefs.author.clone(),
            hide_empty_highlight_hover: app.comment_prefs.hide_empty_highlight_hover,
            flatten_fill_sign_on_save: app.flatten_fill_sign_on_save,
            ask_to_lock_signatures: app.ask_to_lock_signatures,
            date_format: app.session.date_format().to_string(),
            date_language: app.session.date_language().map(str::to_string),
            javascript: app.session.javascript(),
            translate: app.translating.settings.clone(),
        }
    }

    /// The draft a fresh install starts with: the values `PdfCraftApp::with_host` starts the app with, and the
    /// engine session's own for the date format, date language and JavaScript.
    // PLAN: the app's starting values are literals in `PdfCraftApp::with_host`, not a shared item; this list repeats them.
    fn defaults() -> Self {
        let engine = pdfcraft_engine::Session::new();
        let prefs = crate::comments::CommentPrefs::default();
        Self {
            language: i18n::AUTO.to_string(),
            ui_scale: None,
            tools_right: false,
            rail_right: true,
            controls_top: false,
            animation: MotionChoice::System,
            reopen_last_session: false,
            restore_last_view: true,
            reload_changed_files: true,
            update_check_at_start: true,
            show_secured_notice: true,
            show_signature_badges: true,
            recent_limit: crate::RECENT_FILES_DEFAULT,
            system_title_bar: false,
            show_page_edge_shadows: true,
            reading_colors: Default::default(),
            custom_reading_colors: false,
            custom_reading_params: None,
            default_mode: Mode::AllTools,
            view_defaults: ViewDefaults::default(),
            full_screen_fill: true,
            full_screen_escape_exits: true,
            show_form_field_reminder: true,
            highlight_fields: true,
            always_default_view: false,
            text_links: true,
            selection_footer_percent: 0,
            units: Unit::default(),
            show_page_boxes: false,
            scroll_speed: ScrollSpeed::default(),
            invert_middle_drag: false,
            author: prefs.author,
            hide_empty_highlight_hover: prefs.hide_empty_highlight_hover,
            flatten_fill_sign_on_save: false,
            ask_to_lock_signatures: true,
            date_format: engine.date_format().to_string(),
            date_language: engine.date_language().map(str::to_string),
            javascript: engine.javascript(),
            translate: Settings::default(),
        }
    }

    /// Today in `fmt`, with the names of the date language picked here, or of the interface language picked here when
    /// the dates follow it. The error says why the pattern can't be used.
    fn date_text(&self, app: &PdfCraftApp, fmt: &str) -> Result<String, String> {
        let language = self.date_language.as_deref().unwrap_or_else(|| Lang::from_pref(&self.language).code());
        app.session.today_text(Some(fmt), Some(language))
    }
}

impl PdfCraftApp {
    /// Opens Preferences, or leaves the open window as it is.
    pub fn open_preferences(&mut self) {
        if self.preferences.is_none() {
            self.preferences = Some(PreferencesSession::new(self));
        }
    }

    /// Opens Preferences, or leaves the open window as it is, showing the page `page` (the id its `PageSpec` has).
    pub(crate) fn open_preferences_at(&mut self, page: &str) {
        self.open_preferences();
        if let Some(session) = self.preferences.as_mut() {
            session.state.selected = page.to_string();
        }
    }

    /// The language the interface is drawn in: the open window's pick, which it previews, else the saved one.
    pub(crate) fn drawn_language(&self) -> Lang {
        Lang::from_pref(self.preferences.as_ref().map_or(&self.language, |prefs| &prefs.draft.language))
    }

    /// Reflect an external format update without replacing the draft's language.
    pub(crate) fn sync_open_date_format(&mut self) {
        if let Some(prefs) = self.preferences.as_mut() {
            prefs.draft.date_format = self.session.date_format().to_owned();
        }
    }

    /// Reflect an external language update without replacing a partially typed pattern.
    pub(crate) fn sync_open_date_language(&mut self) {
        if let Some(prefs) = self.preferences.as_mut() {
            prefs.draft.date_language = self.session.date_language().map(str::to_owned);
        }
    }

    /// Keep a control-channel page-box change in an open Preferences draft.
    pub(crate) fn sync_open_show_page_boxes(&mut self) {
        if let Some(prefs) = self.preferences.as_mut() {
            prefs.draft.show_page_boxes = self.show_page_boxes;
        }
    }

    /// Applies a placement change from outside Preferences without discarding other draft edits.
    pub(crate) fn set_live_rail_controls_top(&mut self, top: bool) {
        self.rail_controls_top = top;
        if let Some(prefs) = self.preferences.as_mut() {
            prefs.draft.controls_top = top;
        }
    }

    /// Shows the Preferences window for this pass while it is open, and closes it when answered.
    pub(crate) fn show_preferences(&mut self, ui: &mut Ui) {
        let Some(mut session) = self.preferences.take() else {
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(agents) = session.agents.as_mut() {
            agents.refresh(self);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let PreferencesSession { state, draft, selection, host, answers, agents } = &mut session;
        #[cfg(target_arch = "wasm32")]
        let PreferencesSession { state, draft, selection, host, answers } = &mut session;
        let ctx = ui.ctx().clone();
        let output = {
            #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
            let mut prefs = Prefs::new(self, draft, selection, host, answers, &ctx);
            #[cfg(not(target_arch = "wasm32"))]
            {
                prefs.agents = agents.as_mut();
            }
            PreferencesWindow::new(Bind::bound(state))
                // OK, Apply and Cancel: edits wait in the draft, so Cancel and Escape leave the app as it was. Escape
                // closes the window with a field's typing dropped, which is what a staged window wants.
                .mode(PreferencesMode::Staged)
                // A page list beside the shown page, as in the other Craft apps.
                .layout(PreferencesLayout::Paged)
                .embedded()
                .show(ui, &mut prefs)
        };
        if let Some(request) = output.pick_color {
            let answers = Arc::clone(answers);
            let key = request.key.clone();
            self.open_colour_picker(PickerHost::Window(host), request, move |_, _, colour| {
                if let Ok(mut queue) = answers.lock() {
                    queue.push((key, colour));
                }
            });
        }
        if output.closed.is_none() {
            self.preferences = Some(session);
        }
    }
}

/// Strings the pages borrow, built once per pass from the app and the draft. The date texts come from the draft alone, so
/// a pick shows its own date and its own warning before OK.
struct Texts {
    auto_scale: String,
    scale_ids: Vec<(String, String)>,
    date_samples: Vec<String>,
    date_follow: String,
    today: Result<String, String>,
    unwritable: String,
    date_help: String,
    date_custom_id: &'static str,
}

impl Texts {
    fn new(app: &PdfCraftApp, draft: &PrefsDraft, ctx: &egui::Context) -> Self {
        use pdfcraft_engine::dates::DATE_FORMATS;
        let native_pixels = ctx.native_pixels_per_point().unwrap_or(1.0);
        let system_text_scale = craft::ui::runtime::env::system_text_scale(ctx).unwrap_or(1.0);
        let auto_percent = ui_scale::percent(ui_scale::drawn(None, system_text_scale, native_pixels));
        let sample = |f: &str| format!("{}   {f}", draft.date_text(app, f).unwrap_or_default());
        let interface = Lang::from_pref(&draft.language).picker_name(|text| picker_text_is_drawable(ctx, text));
        let today = draft.date_text(app, &draft.date_format);
        let bad = today.as_deref().map(pdfcraft_engine::dates::unwritable).unwrap_or_default();
        let unwritable = if bad.is_empty() {
            String::new()
        } else {
            i18n::fmt(
                tl!(
                    "{chars} can't be written into the PDF yet: Fill & Sign text is Western European only. Pick a numeric format such as dd.mm.yyyy."
                ),
                &[("chars", &bad)],
            )
        };
        Self {
            auto_scale: i18n::fmt(tl!("Auto ({percent}%)"), &[("percent", &auto_percent.to_string())]),
            scale_ids: ui_scale::PRESETS.iter().map(|p| (p.to_string(), format!("{p}%"))).collect(),
            date_samples: DATE_FORMATS.iter().map(|f| sample(f)).collect(),
            date_follow: i18n::fmt(tl!("Same as interface ({language})"), &[("language", interface)]),
            today,
            unwritable,
            date_help: i18n::fmt(
                tl!(
                    "yyyy or yy year · m or mm month · mmm or mmmm month name · d or dd day · ddd or dddd weekday. H, h, M, s and t are time letters and can't be used on their own: put {escape} before a letter to show it as is."
                ),
                &[("escape", "\\")],
            ),
            date_custom_id: "custom",
        }
    }
}

/// The id a choice row reports for the "no value" option of the date language and the interface size.
const AUTO_ID: &str = "auto";
/// The date language option that follows the interface language.
const FOLLOW_ID: &str = "";

/// The app's side of the window: maps rows to the draft and the draft to the app.
struct Prefs<'a> {
    app: &'a mut PdfCraftApp,
    draft: &'a mut PrefsDraft,
    selection: &'a mut SelectionChange,
    host: &'a mut DialogHost,
    answers: &'a Answers,
    ctx: &'a egui::Context,
    texts: Texts,
    /// The AI Integrations page, when the window lets agents in.
    #[cfg(not(target_arch = "wasm32"))]
    agents: Option<&'a mut AgentsPart>,
}

impl<'a> Prefs<'a> {
    fn new(
        app: &'a mut PdfCraftApp,
        draft: &'a mut PrefsDraft,
        selection: &'a mut SelectionChange,
        host: &'a mut DialogHost,
        answers: &'a Answers,
        ctx: &'a egui::Context,
    ) -> Self {
        let texts = Texts::new(app, draft, ctx);
        Self {
            app,
            draft,
            selection,
            host,
            answers,
            ctx,
            texts,
            #[cfg(not(target_arch = "wasm32"))]
            agents: None,
        }
    }
}

type Table<'a, T> = Vec<(T, &'static str, &'a str)>;

/// A choice row over `table` (value, id, label) with `current` chosen.
fn choice_row<'a, T: Copy + PartialEq>(key: &'a str, label: &'a str, current: T, table: &Table<'a, T>) -> RowSpec<'a> {
    let value = table.iter().find(|(v, ..)| *v == current).map_or("", |(_, id, _)| *id);
    RowSpec::new(key, label, RowKind::choice(value, table.iter().map(|(_, id, l)| Entry::new(*id, l.to_string())).collect()))
}

/// The value a choice row's `id` stands for.
fn lookup<T: Copy>(table: &Table<'_, T>, id: &str) -> Option<T> {
    table.iter().find(|(_, i, _)| *i == id).map(|(v, ..)| *v)
}

fn side_table<'a>() -> Table<'a, bool> {
    vec![(false, "left", tl!("Left")), (true, "right", tl!("Right"))]
}

/// Where the view controls (page number, page stepping, zoom, page display) sit: in the rail, or in a bar above the
/// document.
fn controls_table<'a>() -> Table<'a, bool> {
    vec![(false, "rail", tl!("In the rail")), (true, "top", tl!("In a bar at the top"))]
}

fn animation_table<'a>() -> Table<'a, MotionChoice> {
    vec![
        (MotionChoice::System, "system", tl_ctx!("animation effects", "Use system setting")),
        (MotionChoice::Full, "on", tl_ctx!("animation effects", "On")),
        // The Appearance page offers it, so the row has to be able to show it.
        (MotionChoice::Reduced, "reduced", tl_ctx!("animation effects", "Reduced")),
        (MotionChoice::Off, "off", tl_ctx!("animation effects", "Off")),
    ]
}

fn mode_table<'a>() -> Table<'a, Mode> {
    vec![
        (Mode::AllTools, "all", tl!("All tools")),
        (Mode::Read, "read", tl!("Read")),
        (Mode::Edit, "edit", tl!("Edit")),
        (Mode::Convert, "convert", tl!("Convert")),
        (Mode::Sign, "sign", tl!("E-Sign")),
    ]
}

fn layout_table<'a>() -> Table<'a, PageDisplay> {
    vec![(PageDisplay::Single, "single", tl!("Single page")), (PageDisplay::TwoUp, "two-up", tl!("Two-page view"))]
}

fn fit_table<'a>() -> Table<'a, Fit> {
    vec![(Fit::Width, "width", tl!("Fit to width")), (Fit::Page, "page", tl!("Zoom to page level")), (Fit::None, "custom", tl!("Custom"))]
}

fn unit_table<'a>() -> Table<'a, Unit> {
    vec![
        (Unit::Inches, "in", Unit::Inches.label()),
        (Unit::Millimetres, "mm", Unit::Millimetres.label()),
        (Unit::Centimetres, "cm", Unit::Centimetres.label()),
        (Unit::Points, "pt", Unit::Points.label()),
    ]
}

fn speed_table<'a>() -> Table<'a, ScrollSpeed> {
    vec![
        (ScrollSpeed::Slow, "slow", tl_ctx!("scroll speed", ScrollSpeed::Slow.label())),
        (ScrollSpeed::Normal, "normal", tl_ctx!("scroll speed", ScrollSpeed::Normal.label())),
        (ScrollSpeed::Fast, "fast", tl_ctx!("scroll speed", ScrollSpeed::Fast.label())),
    ]
}

/// The reading-colour presets by the id `ReadingColors::mode_name` gives them.
fn reading_presets() -> [(&'static str, &'static str, pdfcraft_render::ReadingColors); 5] {
    [
        ("off", tl!("Off"), pdfcraft_render::ReadingColors::default()),
        ("black-on-white", tl!("Black on white"), pdfcraft_render::ReadingColors::BLACK_ON_WHITE),
        ("white-on-black", tl!("White on black"), pdfcraft_render::ReadingColors::WHITE_ON_BLACK),
        ("yellow-on-black", tl!("Yellow on black"), pdfcraft_render::ReadingColors::YELLOW_ON_BLACK),
        ("green-on-black", tl!("Green on black"), pdfcraft_render::ReadingColors::GREEN_ON_BLACK),
    ]
}

fn rgb(c: [u8; 3]) -> Rgba {
    Rgba([c[0], c[1], c[2], 255])
}

/// Whether the interface can draw a language picker's native name in both the body and semibold faces.
fn picker_text_is_drawable(ctx: &egui::Context, text: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (ctx, text);
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        ctx.fonts_mut(|fonts| {
            fonts.has_glyphs(&egui::FontId::proportional(13.0), text)
                && fonts.has_glyphs(&egui::FontId::new(13.0, egui::FontFamily::Name("semibold".into())), text)
        })
    }
}

/// The name a date-language option shows: the language's own name when the fonts can draw it, else English.
fn date_language_picker_name(ctx: &egui::Context, l: &pdfcraft_engine::dates::DateLanguage) -> &'static str {
    if picker_text_is_drawable(ctx, l.name) { l.name } else { i18n::english_name_for_code(l.code) }
}

impl PreferencesModel for Prefs<'_> {
    fn pages(&self) -> Vec<PageSpec<'_>> {
        let mut pages = vec![
            self.general_page(),
            self.appearance_page(),
            self.documents_page(),
            self.comment_page(),
            self.fill_sign_page(),
            self.javascript_page(),
        ];
        if translate::AVAILABLE {
            pages.push(self.translate_page());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.agents.is_some() {
            let keywords = "agents AI MCP ArtCraft Launcher control port folders";
            pages.push(PageSpec::custom(crate::agents::PAGE, tl!(crate::agents::PAGE_TITLE)).keywords(keywords));
        }
        pages
    }

    fn set(&mut self, key: &str, value: PrefValue) {
        // Kept out of the draft, not only refused by Apply: the person may press that later.
        if key.starts_with("translate.") && crate::agent_scope::confined() {
            return;
        }
        let d = &mut *self.draft;
        match (key, value) {
            ("general.language", PrefValue::Choice(id)) => {
                d.language = id;
                // Previews the language; `cancel` installs the saved one again.
                i18n::set_current(Lang::from_pref(&d.language));
            }
            ("general.scale", PrefValue::Choice(id)) => d.ui_scale = id.parse::<u16>().ok().map(|p| f32::from(p) / 100.0),
            ("general.tools_side", PrefValue::Choice(id)) => d.tools_right = lookup(&side_table(), &id).unwrap_or(d.tools_right),
            ("general.rail_side", PrefValue::Choice(id)) => d.rail_right = lookup(&side_table(), &id).unwrap_or(d.rail_right),
            ("general.rail_controls", PrefValue::Choice(id)) => d.controls_top = lookup(&controls_table(), &id).unwrap_or(d.controls_top),
            ("general.animation", PrefValue::Choice(id)) => {
                let motion = lookup(&animation_table(), &id).unwrap_or(d.animation);
                self.pick_motion(motion);
            }
            ("general.reopen", PrefValue::Bool(v)) => d.reopen_last_session = v,
            ("general.restore_view", PrefValue::Bool(v)) => d.restore_last_view = v,
            ("general.reload", PrefValue::Bool(v)) => d.reload_changed_files = v,
            ("general.updates", PrefValue::Bool(v)) => d.update_check_at_start = v,
            ("general.secured_notice", PrefValue::Bool(v)) => d.show_secured_notice = v,
            ("general.signature_badges", PrefValue::Bool(v)) => d.show_signature_badges = v,
            ("general.recent", PrefValue::Int(v)) => d.recent_limit = usize::try_from(v).unwrap_or(0).min(crate::RECENT_FILES_MAX),
            ("general.title_bar", PrefValue::Bool(v)) => d.system_title_bar = v,
            ("appearance.edge_shadows", PrefValue::Bool(v)) => d.show_page_edge_shadows = v,
            ("view.form_reminder", PrefValue::Bool(v)) => d.show_form_field_reminder = v,
            ("appearance.highlight_fields", PrefValue::Bool(v)) => d.highlight_fields = v,
            ("appearance.reading.mode", PrefValue::Choice(id)) => {
                if id == "custom" {
                    // The custom colours chosen before come back; without any, Custom starts
                    // from the preset shown, or black on white from Off.
                    if !d.custom_reading_colors
                        && let Some(params) = d.custom_reading_params
                    {
                        d.reading_colors = pdfcraft_render::ReadingColors { params: Some(params) };
                    }
                    d.custom_reading_colors = true;
                    if d.reading_colors.params.is_none() {
                        d.reading_colors = pdfcraft_render::ReadingColors::BLACK_ON_WHITE;
                    }
                } else if let Some((.., colors)) = reading_presets().into_iter().find(|(name, ..)| *name == id) {
                    if d.custom_reading_colors {
                        d.custom_reading_params = d.reading_colors.params;
                    }
                    d.custom_reading_colors = false;
                    d.reading_colors = colors;
                }
            }
            ("appearance.reading.text", PrefValue::Color(c)) => {
                if let Some(p) = d.reading_colors.params.as_mut() {
                    p.text = [c.0[0], c.0[1], c.0[2]];
                }
            }
            ("appearance.reading.background", PrefValue::Color(c)) => {
                if let Some(p) = d.reading_colors.params.as_mut() {
                    p.background = [c.0[0], c.0[1], c.0[2]];
                }
            }
            ("appearance.reading.only_black", PrefValue::Bool(v)) => {
                if let Some(p) = d.reading_colors.params.as_mut() {
                    p.only_black = v;
                }
            }
            ("appearance.reading.line_art", PrefValue::Bool(v)) => {
                if let Some(p) = d.reading_colors.params.as_mut() {
                    p.line_art = v;
                }
            }
            ("view.mode", PrefValue::Choice(id)) => d.default_mode = lookup(&mode_table(), &id).unwrap_or(d.default_mode),
            ("view.layout", PrefValue::Choice(id)) => d.view_defaults.display = lookup(&layout_table(), &id).unwrap_or(d.view_defaults.display),
            ("view.continuous", PrefValue::Bool(v)) => d.view_defaults.continuous = v,
            ("view.gaps", PrefValue::Bool(v)) => d.view_defaults.page_gaps = v,
            ("view.full_screen_fill", PrefValue::Bool(v)) => d.full_screen_fill = v,
            ("view.full_screen_escape", PrefValue::Bool(v)) => d.full_screen_escape_exits = v,
            ("view.fit", PrefValue::Choice(id)) => d.view_defaults.fit = lookup(&fit_table(), &id).unwrap_or(d.view_defaults.fit),
            ("view.zoom", PrefValue::Int(v)) => {
                d.view_defaults.fit = Fit::None;
                d.view_defaults.zoom = v.clamp(8, 6400) as f64 / 100.0;
            }
            ("view.always", PrefValue::Bool(v)) => d.always_default_view = v,
            ("view.text_links", PrefValue::Bool(v)) => d.text_links = v,
            ("view.selection_footer_percent", PrefValue::Int(v)) => d.selection_footer_percent = v.clamp(0, 100) as u8,
            ("view.show_page_boxes", PrefValue::Bool(on)) => d.show_page_boxes = on,
            ("view.units", PrefValue::Choice(id)) => d.units = lookup(&unit_table(), &id).unwrap_or(d.units),
            ("view.scroll_speed", PrefValue::Choice(id)) => d.scroll_speed = lookup(&speed_table(), &id).unwrap_or(d.scroll_speed),
            ("view.invert_middle", PrefValue::Bool(v)) => d.invert_middle_drag = v,
            ("comment.author", PrefValue::Text(v)) => d.author = v.chars().take(crate::MAX_AUTHOR_CHARS).collect(),
            ("comment.hide_hover", PrefValue::Bool(v)) => d.hide_empty_highlight_hover = v,
            ("fill.flatten", PrefValue::Bool(v)) => d.flatten_fill_sign_on_save = v,
            ("fill.ask_lock", PrefValue::Bool(v)) => d.ask_to_lock_signatures = v,
            ("fill.date_preset", PrefValue::Choice(id)) => {
                if id != self.texts.date_custom_id {
                    d.date_format = id;
                }
            }
            ("fill.date_language", PrefValue::Choice(id)) => d.date_language = (id != FOLLOW_ID).then_some(id),
            ("javascript.enable", PrefValue::Bool(v)) => d.javascript = v,
            ("translate.backend", PrefValue::Choice(id)) => {
                d.translate.backend = Backend::ALL.into_iter().find(|b| b.id() == id).unwrap_or(d.translate.backend);
            }
            ("translate.address", PrefValue::Text(v)) => d.translate.address = v.trim().chars().take(300).collect(),
            ("translate.model", PrefValue::Choice(v) | PrefValue::Text(v)) => {
                d.translate.models.insert(d.translate.backend, v.trim().chars().take(200).collect());
            }
            ("translate.native", PrefValue::Choice(code)) => d.translate.native = code,
            _ => {}
        }
    }

    fn custom_row(&mut self, ui: &mut Ui, key: &str) -> bool {
        if key == "translate.test" {
            return self.app.translating.test_row(ui, &mut self.draft.translate);
        }
        if key != "fill.date_pattern" {
            return false;
        }
        let before = self.draft.date_format.clone();
        let mut text = self.draft.date_format.clone();
        TextField::new(tl!("Pattern"), Bind::bound(&mut text)).limit(pdfcraft_engine::dates::MAX_DATE_FORMAT_CHARS).show(ui);
        self.draft.date_format = text;
        match &self.texts.today {
            Ok(today) => {
                let line = i18n::fmt(tl!("Today: {date}"), &[("date", today)]);
                Notice::new(Tone::Info, Label::from(line)).layout(NoticeLayout::Inline).show(ui);
            }
            Err(e) => {
                Notice::new(Tone::Bad, Label::from(e.clone())).layout(NoticeLayout::Inline).show(ui);
            }
        }
        if !self.texts.unwritable.is_empty() {
            Notice::new(Tone::Warn, Label::from(self.texts.unwritable.clone())).layout(NoticeLayout::Inline).show(ui);
        }
        self.draft.date_format != before
    }

    fn custom_page(&mut self, ui: &mut Ui, page: &str) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if page == crate::agents::PAGE
            && let Some(agents) = self.agents.as_deref_mut()
        {
            return agents.show(ui);
        }
        if page != "appearance" {
            return false;
        }
        let before = self.selection.clone();
        // PdfCraft keeps its own appearance and no favourite themes (L-224).
        let Some(suite) = self.app.suite_view() else { return false };
        let system_dark = craft::ui::runtime::env::system_appearance(self.ctx).appearance.mode == Some(craft::theme::Mode::Dark);
        AppearancePage::new(&suite, Bind::bound(&mut *self.selection))
            .can_favorite(false)
            .size(false)
            .text_size(false)
            .contrast(false)
            .system_dark(system_dark)
            .show(ui);
        let changed = *self.selection != before;
        if let Some(motion) = self.selection.motion.filter(|_| self.selection.motion != before.motion) {
            self.pick_motion(motion);
        }
        changed
    }

    fn reset_page(&mut self, page: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        if page == crate::agents::PAGE
            && let Some(agents) = self.agents.as_deref_mut()
        {
            agents.draft.set(crate::agents::PAGE, &crate::agents::prefs_json(&crate::agents::AgentPrefs::default()));
            return;
        }
        let fresh = PrefsDraft::defaults();
        let d = &mut *self.draft;
        match page {
            "general" => {
                d.language = fresh.language;
                i18n::set_current(Lang::from_pref(&d.language));
                d.ui_scale = fresh.ui_scale;
                d.tools_right = fresh.tools_right;
                d.rail_right = fresh.rail_right;
                d.controls_top = fresh.controls_top;
                d.reopen_last_session = fresh.reopen_last_session;
                d.restore_last_view = fresh.restore_last_view;
                d.reload_changed_files = fresh.reload_changed_files;
                d.update_check_at_start = fresh.update_check_at_start;
                d.show_secured_notice = fresh.show_secured_notice;
                d.show_signature_badges = fresh.show_signature_badges;
                d.recent_limit = fresh.recent_limit;
                d.system_title_bar = fresh.system_title_bar;
                self.pick_motion(fresh.animation);
            }
            "appearance" => {
                *self.selection = SelectionChange::default();
                d.animation = self.app.animation_effects;
                d.show_page_edge_shadows = fresh.show_page_edge_shadows;
                d.reading_colors = fresh.reading_colors;
                d.custom_reading_colors = fresh.custom_reading_colors;
                d.custom_reading_params = fresh.custom_reading_params;
                d.highlight_fields = fresh.highlight_fields;
            }
            "documents" => {
                d.default_mode = fresh.default_mode;
                d.view_defaults = fresh.view_defaults;
                d.full_screen_fill = fresh.full_screen_fill;
                d.full_screen_escape_exits = fresh.full_screen_escape_exits;
                d.always_default_view = fresh.always_default_view;
                d.show_form_field_reminder = fresh.show_form_field_reminder;
                d.text_links = fresh.text_links;
                d.selection_footer_percent = fresh.selection_footer_percent;
                d.units = fresh.units;
                d.show_page_boxes = fresh.show_page_boxes;
                d.scroll_speed = fresh.scroll_speed;
                d.invert_middle_drag = fresh.invert_middle_drag;
            }
            "comment" => {
                d.author = fresh.author;
                d.hide_empty_highlight_hover = fresh.hide_empty_highlight_hover;
            }
            "fill" => {
                d.flatten_fill_sign_on_save = fresh.flatten_fill_sign_on_save;
                d.ask_to_lock_signatures = fresh.ask_to_lock_signatures;
                d.date_format = fresh.date_format;
                d.date_language = fresh.date_language;
            }
            "javascript" => d.javascript = fresh.javascript,
            crate::translate_ui::PAGE if !crate::agent_scope::confined() => d.translate = fresh.translate,
            _ => {}
        }
    }

    fn nested(&mut self, ui: &mut Ui) {
        self.host.run(ui);
        let answered = self.answers.lock().map(|mut queue| std::mem::take(&mut *queue)).unwrap_or_default();
        for (key, colour) in answered {
            self.set_color(&key, colour);
        }
    }

    fn nested_open(&self) -> bool {
        !self.host.is_empty()
    }
}

impl PreferencesDraft for Prefs<'_> {
    fn differs(&self) -> bool {
        let mut saved = PrefsDraft::from_app(self.app);
        // Opening the custom colour controls is a UI choice, even if no colour has changed.
        saved.custom_reading_colors = self.draft.custom_reading_colors;
        // While Custom is chosen the palette being edited is `reading_colors`; the remembered one follows it when it
        // is applied, so it is no change of its own.
        if self.draft.custom_reading_colors {
            saved.custom_reading_params = self.draft.custom_reading_params;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.agents.as_deref().is_some_and(|agents| agents.edited() != agents.saved) {
            return true;
        }
        *self.draft != saved || *self.selection != SelectionChange::default()
    }

    fn ok_blocked(&self) -> Option<Label> {
        self.texts.today.as_ref().err().map(|e| Label::from(e.clone()))
    }

    fn apply(&mut self) -> Result<(), String> {
        // Everything that can be refused goes first, and what it changed goes back if any of it is, so a refusal leaves
        // the app as it was.
        let dock = Arc::clone(&self.app.dock);
        let rail_side = self.app.rail_side;
        let date_format = self.app.session.date_format().to_owned();
        let date_language = self.app.session.date_language().map(str::to_owned);
        if let Err(refused) = self.apply_refusable() {
            self.app.dock = dock;
            self.app.rail_side = rail_side;
            // Both came from the session, so it takes them back.
            let _ = self.app.session.set_date_format(&date_format);
            let _ = self.app.session.set_date_language(date_language.as_deref());
            return Err(refused);
        }
        let d = self.draft.clone();
        self.app.translating.settings = d.translate.clone();
        let old_defaults = self.app.view_defaults;
        let old_always = self.app.always_default_view;

        self.app.language = d.language;
        i18n::set_current(Lang::from_pref(&self.app.language));
        self.app.ui_scale = d.ui_scale;
        self.app.rail_controls_top = d.controls_top;
        self.app.animation_effects = d.animation;
        self.app.reopen_last_session = d.reopen_last_session;
        self.app.restore_last_view = d.restore_last_view;
        self.app.reload_changed_files = d.reload_changed_files;
        self.app.update_check_at_start = d.update_check_at_start;
        self.app.show_secured_notice = d.show_secured_notice;
        self.app.show_signature_badges = d.show_signature_badges;
        self.app.recent_limit = d.recent_limit;
        self.app.recent.truncate(d.recent_limit);
        let title_bar = if d.system_title_bar { TitleBarPref::System } else { TitleBarPref::Integrated };
        if title_bar != self.app.title_bar_choice {
            self.app.title_bar_choice = title_bar;
            self.app.set_title_bar_choice(self.ctx, title_bar);
            self.app.applied_title_bar = Some(title_bar);
        }
        self.app.show_page_edge_shadows = d.show_page_edge_shadows;
        self.app.set_reading_colors(d.reading_colors);
        self.app.custom_reading_colors = if d.custom_reading_colors { d.reading_colors.params } else { d.custom_reading_params };
        self.app.default_mode = d.default_mode;
        self.app.view_defaults = d.view_defaults;
        self.app.full_screen_fill = d.full_screen_fill;
        self.app.full_screen_escape_exits = d.full_screen_escape_exits;
        self.app.show_form_field_reminder = d.show_form_field_reminder;
        self.app.highlight_fields = d.highlight_fields;
        self.app.always_default_view = d.always_default_view;
        self.app.text_links = d.text_links;
        self.app.set_selection_footer_percent(d.selection_footer_percent);
        self.app.units = d.units;
        self.app.show_page_boxes = d.show_page_boxes;
        self.app.scroll_speed = d.scroll_speed;
        self.app.invert_middle_drag = d.invert_middle_drag;
        // A name of only spaces is no name, as it is when the settings are read back.
        self.app.comment_prefs.author = d.author.trim().to_string();
        self.app.comment_prefs.hide_empty_highlight_hover = d.hide_empty_highlight_hover;
        self.app.flatten_fill_sign_on_save = d.flatten_fill_sign_on_save;
        self.app.ask_to_lock_signatures = d.ask_to_lock_signatures;

        self.app.session.set_javascript(d.javascript);
        self.app.apply_selection(std::mem::take(&mut *self.selection));

        let defaults = self.app.view_defaults;
        let changes = ViewPrefChanges {
            always_reset: old_always != self.app.always_default_view,
            layout: old_defaults.display != defaults.display,
            continuous: old_defaults.continuous != defaults.continuous,
            gaps: old_defaults.page_gaps != defaults.page_gaps,
            fit: old_defaults.fit != defaults.fit,
            zoom: old_defaults.zoom != defaults.zoom,
        };
        if self.app.always_default_view && changes.any() {
            for view in &mut self.app.views {
                apply_view_pref_changes(view, &defaults, changes);
            }
        } else if let Some(view) = self.app.active.and_then(|i| self.app.views.get_mut(i)) {
            apply_view_pref_changes(view, &defaults, ViewPrefChanges { always_reset: false, ..changes });
        }
        Ok(())
    }

    fn cancel(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(agents) = self.agents.as_deref_mut() {
            agents.reset();
        }
        i18n::set_current(Lang::from_pref(&self.app.language));
        *self.selection = SelectionChange::default();
    }
}

impl Prefs<'_> {
    /// Picks the motion in both drafts: General's Animation effects and Appearance's Motion are one setting, so the last
    /// pick wins on either page and both show it.
    fn pick_motion(&mut self, motion: MotionChoice) {
        self.draft.animation = motion;
        self.selection.motion = (motion != self.app.animation_effects).then_some(motion);
    }

    /// Takes the parts of the draft the app can still refuse: the date pattern and language, the two sides and the agent
    /// settings. [`Self::apply`] puts all but the last back when one is refused.
    fn apply_refusable(&mut self) -> Result<(), String> {
        // Where a document's text is sent is the person's choice too, not an agent's.
        if self.draft.translate != self.app.translating.settings && crate::agent_scope::confined() {
            self.draft.translate = self.app.translating.settings.clone();
            return Err("agents can't change the translation settings: the person sets them in Preferences › Translate".into());
        }
        let d = &*self.draft;
        d.date_text(self.app, &d.date_format)?;
        self.app.session.set_date_format(&d.date_format).map_err(|_| tl!("The date pattern can't be used.").to_string())?;
        self.app.session.set_date_language(d.date_language.as_deref()).map_err(|_| tl!("The date language can't be used.").to_string())?;
        // The rail first: it carries the side panels with it, and a closed Tools pane can be recorded beside one of
        // them, so the Tools side is set against the rail's final place and both end on the sides picked.
        crate::side_panels::set_rail_side(self.app, if d.rail_right { DockSide::End } else { DockSide::Start })?;
        crate::side_panels::set_tools_on_right(self.app, d.tools_right)?;
        // The agent settings last, as they are saved at once: an agent's input clicking through this page is refused,
        // and the page goes back to what is saved.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(agents) = self.agents.as_deref_mut() {
            let edited = agents.edited();
            if edited != agents.saved {
                if let Err(refused) = self.app.set_agent_settings(edited.clone()) {
                    agents.reset();
                    return Err(refused);
                }
                agents.saved = edited;
            }
        }
        Ok(())
    }

    fn general_page(&self) -> PageSpec<'_> {
        let d = &*self.draft;
        let t = &self.texts;
        let mut languages = vec![Entry::new(i18n::AUTO, tl!("Auto"))];
        let drawable = |text: &str| picker_text_is_drawable(self.ctx, text);
        languages.extend(Lang::for_picker_by(|l| l.picker_name(drawable)).into_iter().map(|l| Entry::new(l.code(), l.picker_name(drawable))));
        let language = if Lang::from_code(&d.language).is_some() { d.language.as_str() } else { i18n::AUTO };
        let mut scales = vec![Entry::new(AUTO_ID, t.auto_scale.clone())];
        scales.extend(t.scale_ids.iter().map(|(id, label)| Entry::new(id.as_str(), label.clone())));
        let scale = d.ui_scale.map_or(AUTO_ID, |f| {
            t.scale_ids.iter().find(|(id, _)| id.parse::<u32>().is_ok_and(|p| p == ui_scale::percent(f))).map_or(AUTO_ID, |(id, _)| id.as_str())
        });
        let mut rows = vec![
            RowSpec::new("general.language", tl!("Interface language"), RowKind::choice(language, languages)),
            RowSpec::new("general.scale", tl!("Interface size"), RowKind::choice(scale, scales))
                .help(tl!("Auto follows the system's text size. Pages always render at the display's full resolution.")),
            choice_row("general.tools_side", tl!("Tools panel side"), d.tools_right, &side_table()),
            choice_row("general.rail_side", tl!("Navigation rail side"), d.rail_right, &side_table()),
            choice_row("general.rail_controls", tl!("Page navigation controls"), d.controls_top, &controls_table()),
            choice_row("general.animation", tl!("Animation effects"), d.animation, &animation_table()),
        ];
        #[cfg(not(target_arch = "wasm32"))]
        {
            rows.push(RowSpec::new(
                "general.reopen",
                tl!("Reopen the files that were open when PdfCraft last closed"),
                RowKind::Bool(d.reopen_last_session),
            ));
            rows.push(RowSpec::new(
                "general.restore_view",
                tl!("Restore the last view (page, zoom and page display) when a document is opened again"),
                RowKind::Bool(d.restore_last_view),
            ));
            rows.push(RowSpec::new("general.reload", tl!("Reload documents when their files change on disk"), RowKind::Bool(d.reload_changed_files)));
            rows.push(RowSpec::new("general.updates", tl!("Check for updates when PdfCraft starts"), RowKind::Bool(d.update_check_at_start)));
        }
        rows.push(RowSpec::new("general.secured_notice", tl!("Show a notice when a document is secured"), RowKind::Bool(d.show_secured_notice)));
        // Viewer chrome only: validation and the Signatures panel are the same either way (#4221).
        rows.push(RowSpec::new(
            "general.signature_badges",
            tl!("Show validation marks over signed signatures"),
            RowKind::Bool(d.show_signature_badges),
        ));
        #[cfg(not(target_arch = "wasm32"))]
        rows.push(
            RowSpec::new("general.recent", tl!("Recent files to keep"), RowKind::int(d.recent_limit as i64, 0..=crate::RECENT_FILES_MAX as i64))
                .help(tl!("Lowering this forgets the oldest files. At 0 there is no list.")),
        );
        rows.push(
            RowSpec::new("general.title_bar", tl!("Use system title bar"), RowKind::Bool(d.system_title_bar))
                .help(if cfg!(target_os = "linux") {
                    tl!(
                        "Show a basic title bar for the window buttons instead of the tab strip. GNOME doesn't draw title bars for apps, so this one doesn't follow its theme."
                    )
                } else {
                    tl!("Show a basic title bar for the window buttons instead of the tab strip.")
                })
                .visible(self.app.system_title_bar_available(self.ctx)),
        );
        PageSpec::new("general", tl!("General & Interface"), rows)
    }

    fn appearance_page(&self) -> PageSpec<'_> {
        let d = &*self.draft;
        let mode = if d.custom_reading_colors { "custom" } else { d.reading_colors.mode_name() };
        let presets = reading_presets();
        let mut modes: Vec<_> = presets.iter().map(|(id, label, _)| Entry::new(*id, *label)).collect();
        modes.push(Entry::new("custom", tl!("Custom")));
        let custom = mode == "custom";
        let (text, background, only_black, line_art) =
            d.reading_colors.params.map_or(([0, 0, 0], [255, 255, 255], false, true), |p| (p.text, p.background, p.only_black, p.line_art));
        let reading = vec![
            RowSpec::new("appearance.reading.mode", tl!("Reading colours"), RowKind::choice(mode, modes)),
            RowSpec::new("appearance.reading.text", tl!("Text"), RowKind::Color(rgb(text))).enabled(custom),
            RowSpec::new("appearance.reading.background", tl!("Page background"), RowKind::Color(rgb(background))).enabled(custom),
            RowSpec::new("appearance.reading.only_black", tl!("Only change the colour of black text or line art"), RowKind::Bool(only_black))
                .enabled(custom),
            RowSpec::new("appearance.reading.line_art", tl!("Change the colour of line art as well as text"), RowKind::Bool(line_art))
                .enabled(custom),
        ];
        let display = vec![
            RowSpec::new("appearance.edge_shadows", tl!("Show Page Edge Shadows"), RowKind::Bool(d.show_page_edge_shadows)),
            RowSpec::new("appearance.highlight_fields", tl!("Highlight fields"), RowKind::Bool(d.highlight_fields)),
        ];
        PageSpec::custom("appearance", tl_ctx!("theme", "Appearance"))
            .group(GroupSpec::new(None, display))
            .group(GroupSpec::new(Some(tl!("Reading colours")), reading))
            .footnote(tl!("Colours are remapped while rendering; the document itself never changes."))
    }

    fn documents_page(&self) -> PageSpec<'_> {
        let d = &*self.draft;
        let v = &d.view_defaults;
        let rows = vec![
            choice_row("view.mode", tl!("Default workspace mode"), d.default_mode, &mode_table())
                .help(tl!("Used when opening PDFs. An explicit launch or control mode takes precedence for the session.")),
            RowSpec::new("view.form_reminder", tl!("Show form field reminder"), RowKind::Bool(d.show_form_field_reminder)),
            choice_row("view.layout", tl!("Default page display"), v.display, &layout_table()),
            RowSpec::new("view.continuous", tl!("Continuous scrolling"), RowKind::Bool(v.continuous)),
            RowSpec::new("view.gaps", tl!("Show gaps between pages"), RowKind::Bool(v.page_gaps))
                .help(tl!("Hide gaps to join page edges. Margins inside the PDF remain unchanged.")),
            RowSpec::new("view.full_screen_fill", tl!("Full screen fills the screen with one page at a time"), RowKind::Bool(d.full_screen_fill))
                .help(tl!("Turn off to keep the page display, such as continuous scrolling, in full screen.")),
            RowSpec::new("view.full_screen_escape", tl!("Esc leaves full screen"), RowKind::Bool(d.full_screen_escape_exits))
                .help(tl!("Turn off so that only Ctrl+L (⌘L on macOS) leaves full screen, as for a kiosk display.")),
            choice_row("view.fit", tl!("Default zoom"), v.fit, &fit_table())
                .help(tl!("Used when a PDF doesn't ask for a layout or zoom. Continuous scrolling never snaps between pages.")),
            RowSpec::new("view.zoom", tl!("Custom zoom (%)"), RowKind::int((v.zoom * 100.0).round() as i64, 8..=6400)),
            RowSpec::new("view.always", tl!("Always use my default zoom and page layout"), RowKind::Bool(d.always_default_view)),
            RowSpec::new("view.text_links", tl!("Open web and email addresses written in the page text"), RowKind::Bool(d.text_links))
                .help(tl!("Only web (http, https) and email addresses open, and PdfCraft asks first, as for other links.")),
            RowSpec::new(
                "view.selection_footer_percent",
                tl!("Footer excluded from text selection (% of page height)"),
                RowKind::int(i64::from(d.selection_footer_percent), 0..=100),
            )
            .help(tl!("Skip text in the bottom part of each page when selecting and copying. Set to 0 to include the whole page.")),
            choice_row("view.units", tl!("Units"), d.units, &unit_table()).help(tl!("For page sizes and margins.")),
            RowSpec::new("view.show_page_boxes", tl!("Show art, trim and bleed boxes"), RowKind::Bool(d.show_page_boxes))
                .help(tl!("Box edge marks: bleed has one tick, trim has two, and art has three.")),
            choice_row("view.scroll_speed", tl!("Scroll speed (mouse wheel and arrow keys)"), d.scroll_speed, &speed_table()),
            RowSpec::new("view.invert_middle", tl!("Invert middle-button drag"), RowKind::Bool(d.invert_middle_drag))
                .help(tl!("Panning or auto-scrolling with the middle (wheel) button moves the page the other way.")),
        ];
        PageSpec::new("documents", tl!("Documents and view"), rows)
    }

    fn comment_page(&self) -> PageSpec<'_> {
        let d = &*self.draft;
        let rows = vec![
            RowSpec::new("comment.author", tl!("Name on new comments"), RowKind::Text(d.author.as_str())),
            RowSpec::new(
                "comment.hide_hover",
                tl!("Hide hover previews for highlights without comment text"),
                RowKind::Bool(d.hide_empty_highlight_hover),
            ),
        ];
        PageSpec::new("comment", tl!("Comment"), rows)
    }

    fn fill_sign_page(&self) -> PageSpec<'_> {
        use pdfcraft_engine::dates::{DATE_FORMATS, DATE_LANGUAGES};
        let d = &*self.draft;
        let t = &self.texts;
        let preset = DATE_FORMATS.iter().position(|f| *f == d.date_format).and_then(|i| DATE_FORMATS.get(i).copied()).unwrap_or(t.date_custom_id);
        let mut presets: Vec<_> = DATE_FORMATS.iter().zip(&t.date_samples).map(|(f, sample)| Entry::new(*f, sample.clone())).collect();
        presets.push(Entry::new(t.date_custom_id, tl!("Custom")));
        let mut languages = vec![Entry::new(FOLLOW_ID, t.date_follow.clone())];
        languages.extend(DATE_LANGUAGES.iter().map(|l| Entry::new(l.code, date_language_picker_name(self.ctx, l))));
        let language = d.date_language.as_deref().filter(|c| DATE_LANGUAGES.iter().any(|l| l.code == *c)).unwrap_or(FOLLOW_ID);
        let rows = vec![
            RowSpec::new("fill.flatten", tl!("Flatten Fill & Sign when saving"), RowKind::Bool(d.flatten_fill_sign_on_save))
                .help(tl!("Text, marks and signatures become part of the page. Other comments stay editable.")),
            RowSpec::new(
                "fill.ask_lock",
                tl!("Otherwise, ask on the first save after a signature is placed"),
                RowKind::Bool(d.ask_to_lock_signatures),
            )
            .enabled(!d.flatten_fill_sign_on_save),
            RowSpec::new("fill.date_preset", tl!("Fill & Sign dates"), RowKind::choice(preset, presets)).keywords(tl!("Date format")),
            RowSpec::new("fill.date_pattern", tl!("Pattern"), RowKind::CustomRows).keywords(tl!("Date format")).help(t.date_help.as_str()),
            RowSpec::new("fill.date_language", tl!("Language"), RowKind::choice(language, languages)).keywords(tl!("Date format")),
        ];
        PageSpec::new("fill", tl!("Fill & Sign"), rows)
    }

    fn javascript_page(&self) -> PageSpec<'_> {
        let rows = vec![
            RowSpec::new("javascript.enable", tl!("Use JavaScript"), RowKind::Bool(self.draft.javascript)).help(tl!(
                "Scripts run in a sandbox without file or network access. A script that asks to open a web page needs your permission first. With JavaScript off, Acrobat's standard format, validate and calculate functions still work."
            )),
        ];
        PageSpec::new("javascript", "JavaScript", rows)
    }

    fn translate_page(&self) -> PageSpec<'_> {
        let d = &self.draft.translate;
        let local = d.backend == Backend::Local;
        let backends = Backend::ALL.map(|b| Entry::new(b.id(), if b == Backend::Local { tl!("Local model") } else { b.app() })).to_vec();
        let models = self.app.translating.models(d);
        let model = if models.is_empty() {
            RowSpec::new("translate.model", tl!("Model"), RowKind::Text(d.model())).placeholder(if local {
                tl!("Filled in by the test")
            } else {
                tl!("The app's own choice")
            })
        } else {
            let mut entries: Vec<_> = models.iter().map(|m| Entry::new(m.as_str(), m.clone())).collect();
            if !models.iter().any(|m| m == d.model()) {
                entries.insert(0, Entry::new(d.model(), d.model().to_string()));
            }
            RowSpec::new("translate.model", tl!("Model"), RowKind::choice(d.model(), entries))
        };
        let rows = vec![
            RowSpec::new("translate.backend", tl!("Translator"), RowKind::choice(d.backend.id(), backends))
                .help(if local {
                    tl!("Uses a model app on this computer. Turn on its local server there and load a model.")
                } else {
                    tl!("Uses the app installed on this computer with the account you are signed in to there. Its usage limits apply.")
                })
                .keywords("Claude ChatGPT AI"),
            RowSpec::new("translate.address", tl!("Address"), RowKind::Text(&d.address))
                .placeholder(translate::DEFAULT_ADDRESS)
                .help(tl!("The address the model app shows for its local server."))
                .visible(local),
            model,
            RowSpec::new(
                "translate.native",
                tl!("Your language"),
                RowKind::choice(crate::translate_ui::native(d).code, crate::translate_ui::language_entries()),
            )
            .help(tl!("Selected text is translated into this language, and text already in it into English. The popup can change it each time.")),
            RowSpec::new("translate.test", tl!("Test translation"), RowKind::CustomRows),
        ];
        // Locked while an agent's input is handled: a field keeps what is typed into it and hands it over later, when
        // the person clicks elsewhere.
        let person = !crate::agent_scope::confined();
        let rows = rows.into_iter().map(|row| row.enabled(person)).collect();
        PageSpec::new(crate::translate_ui::PAGE, tl!("Translate"), rows)
    }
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

impl ViewPrefChanges {
    /// Whether any default or the "always" switch changed.
    fn any(self) -> bool {
        self.always_reset || self.layout || self.continuous || self.gaps || self.fit || self.zoom
    }
}

fn apply_view_pref_changes(view: &mut crate::DocView, defaults: &ViewDefaults, changes: ViewPrefChanges) {
    if changes.always_reset || changes.gaps {
        view.view.page_gaps = defaults.page_gaps;
    }
    if let Some(saved) = view.saved_display_mut() {
        if changes.always_reset || changes.layout {
            saved.display = defaults.display;
        }
        if changes.always_reset || changes.continuous {
            saved.continuous = defaults.continuous;
        }
        // A staged window compares only its final draft with the saved defaults, so a zoom edit followed by a fit
        // choice can leave the fit unchanged: either change sets the final fit, and the zoom only with a custom zoom.
        if changes.always_reset || changes.fit || changes.zoom {
            saved.fit = defaults.fit;
            if defaults.fit == Fit::None {
                saved.zoom = defaults.zoom;
            }
        }
    } else {
        // The page view's next pass takes the display, fit and zoom from its state and keeps the current page in view.
        let shown = &mut view.view;
        if changes.always_reset || changes.layout {
            shown.display = defaults.display;
        }
        if changes.always_reset || changes.continuous {
            shown.continuous = defaults.continuous;
        }
        // As above: either change sets the final fit, and the zoom only with a custom zoom.
        if changes.always_reset || changes.fit || changes.zoom {
            shown.fit = defaults.fit;
            if defaults.fit == Fit::None {
                shown.zoom = defaults.zoom;
            }
        }
    }
}
