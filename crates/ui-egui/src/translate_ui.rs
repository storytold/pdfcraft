//! Translate on selected text: the popup beside the words, and the test in Preferences › Translate.
//! The work itself is `pdfcraft_engine::translate`, run on the app's job queue.

use craft::host::queue::Priority;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::overlay::Dismiss;
use craft::ui::contract::{Bind, Entry, LeastWidth, Props as _, Scroll, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Spinner, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::popover::Popover;
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::style::TypeRole;
use egui::{Pos2, Ui};
use pdfcraft_engine::DocId;
use pdfcraft_engine::translate::{self, Backend, Check, Destination, ENGLISH, Error, LANGUAGES, Language, Request, SAMPLE, Settings, Translation};

use crate::PdfCraftApp;
use crate::i18n;

/// The room the popup keeps for all but the translation: the languages, the captions and the buttons, in points.
const POPUP_REST: f32 = 160.0;

/// The id of the Preferences page.
pub(crate) const PAGE: &str = "translate";

/// A finished job of the translation queue.
pub(crate) enum Finished {
    Translated(Result<Translation, Error>),
    Checked(Check),
}

/// The popup: what it asked for and what came back.
struct Popup {
    /// The document the words are in: the popup closes when another comes to the front.
    doc: DocId,
    /// The job it waits for; an answer to any other is stale.
    serial: u64,
    at: Pos2,
    request: Request,
    answer: Option<Result<Translation, Error>>,
    copied: bool,
}

/// A test of the settings from Preferences.
struct Test {
    serial: u64,
    /// The settings tested: the result says nothing about others.
    settings: Settings,
    found: Option<Check>,
}

pub(crate) struct Translating {
    pub settings: Settings,
    jobs: crate::Queue<u64, Finished>,
    serial: u64,
    popup: Option<Popup>,
    /// Asked for before anything was set up: goes ahead once Preferences closes with a translator chosen.
    waiting: Option<(DocId, Request, Pos2)>,
    test: Option<Test>,
    /// The models the server at an address offered.
    models: (String, Vec<String>),
}

/// The language the person reads: the one chosen, or the interface's until then.
pub(crate) fn native(settings: &Settings) -> &'static Language {
    translate::language(&settings.native).or_else(|| translate::language(i18n::current().code())).unwrap_or(&ENGLISH)
}

pub(crate) fn language_entries() -> Vec<Entry<&'static str>> {
    LANGUAGES.iter().map(|l| Entry::new(l.code, tl!(l.name))).collect()
}

fn explain(error: &Error) -> String {
    match error {
        Error::NoText => tl!("There is no text to translate.").to_string(),
        Error::Address => i18n::fmt(tl!("The address must be a web address such as {example}."), &[("example", translate::DEFAULT_ADDRESS)]),
        Error::NoModel => tl!("No model is chosen. Load or download one in your model app first.").to_string(),
        Error::Proxy => {
            tl!("This computer sends web requests through a proxy, so the text would leave it. Add 127.0.0.1 and localhost to its NO_PROXY setting, then restart PdfCraft.")
                .to_string()
        }
        Error::Unreachable(why) => {
            i18n::fmt(tl!("The local model doesn't answer. Check that its app is running and the address is right. ({why})"), &[("why", why)])
        }
        Error::Model(why) => {
            i18n::fmt(tl!("The local model gave no answer ({why}). Open its app and check that this model loads there."), &[("why", why)])
        }
        Error::NotInstalled(backend) => {
            i18n::fmt(tl!("{app} wasn't found on this computer. Install its app or command and sign in there first."), &[("app", backend.app())])
        }
        Error::TimedOut => tl!("The translator took too long and was stopped.").to_string(),
        Error::Cancelled => tl!("The translation was cancelled.").to_string(),
        Error::Empty => tl!("The translator gave an empty answer.").to_string(),
        Error::Refused(why) => i18n::fmt(tl!("The translator couldn't do it: {why}"), &[("why", why)]),
    }
}

/// Which model answers, and where the text goes to reach it.
fn disclosure(settings: &Settings) -> String {
    let who = match (settings.backend, settings.model()) {
        (Backend::Local, "") => tl!("Local model").to_string(),
        (Backend::Local, model) => model.to_string(),
        (app, "") => app.app().to_string(),
        (app, model) => format!("{} ({model})", app.app()),
    };
    match settings.destination() {
        Some(Destination::ThisComputer) => i18n::fmt(tl!("{who} · the text stays on this computer"), &[("who", &who)]),
        Some(Destination::Sent(to)) => i18n::fmt(tl!("{who} · the text is sent to {to}"), &[("who", &who), ("to", &to)]),
        None => who,
    }
}

/// Who translated, in a few words.
fn credit(backend: Backend) -> String {
    match backend {
        Backend::Local => tl!("by local model").to_string(),
        app => i18n::fmt(tl!("by {app}"), &[("app", app.app())]),
    }
}

fn caption(ui: &mut Ui, text: String) {
    Text::new(text).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
}

/// What the person chose in the popup.
enum Pick {
    Target(&'static Language),
    Copy,
    Retry,
    Settings,
    Close,
}

impl Translating {
    pub(crate) fn new(jobs: crate::Queue<u64, Finished>) -> Self {
        Translating { settings: Settings::default(), jobs, serial: 0, popup: None, waiting: None, test: None, models: Default::default() }
    }

    fn submit(&mut self, job: impl FnOnce(&dyn Fn() -> bool) -> Finished + Send + 'static) -> u64 {
        self.serial += 1;
        self.jobs.submit(self.serial, Priority::VISIBLE, move |cancel| job(&|| cancel.is_cancelled()));
        self.serial
    }

    fn cancel(&self, serial: u64) {
        self.jobs.reprioritize(|key, priority| (*key != serial).then_some(priority));
    }

    fn start(&mut self, doc: DocId, request: Request, at: Pos2) {
        self.close_popup();
        let (settings, asked) = (self.settings.clone(), request.clone());
        let serial = self.submit(move |cancelled| Finished::Translated(translate::translate(&settings, &asked, cancelled)));
        self.popup = Some(Popup { doc, serial, at, request, answer: None, copied: false });
    }

    fn close_popup(&mut self) {
        if let Some(popup) = self.popup.take() {
            self.cancel(popup.serial);
        }
    }

    fn start_test(&mut self, settings: &Settings) {
        if let Some(test) = self.test.take() {
            self.cancel(test.serial);
        }
        let (settings, tested) = (settings.clone(), settings.clone());
        let native = native(&settings);
        let serial = self.submit(move |cancelled| Finished::Checked(translate::check(&settings, native, cancelled)));
        self.test = Some(Test { serial, settings: tested, found: None });
    }

    fn take_answers(&mut self, ctx: &egui::Context) {
        while let Some(done) = self.jobs.try_recv() {
            match done.result {
                Finished::Translated(answer) => {
                    let Some(popup) = self.popup.as_mut().filter(|p| p.serial == done.key) else { continue };
                    // The answer arrives away from the keyboard focus.
                    announce(ctx, answer.as_ref().map_or_else(explain, |t| t.text.clone()), Politeness::Polite);
                    popup.answer = Some(answer);
                }
                Finished::Checked(found) => {
                    let Some(test) = self.test.as_mut().filter(|t| t.serial == done.key) else { continue };
                    if !found.models.is_empty() {
                        self.models = (test.settings.address.clone(), found.models.clone());
                    }
                    test.found = Some(found);
                }
            }
        }
    }

    /// The models to choose from in `settings`, once a test has listed them.
    pub(crate) fn models(&self, settings: &Settings) -> &[String] {
        if settings.backend == Backend::Local && self.models.0 == settings.address { &self.models.1 } else { &[] }
    }

    /// Preferences' test row over the settings being edited. Returns whether it changed them: a test fills
    /// in the model when none was chosen.
    pub(crate) fn test_row(&mut self, ui: &mut Ui, draft: &mut Settings) -> bool {
        let mut changed = false;
        if let Some(test) = self.test.as_mut()
            && let Some(found) = &test.found
            && test.settings == *draft
            && draft.model().is_empty()
            && !found.model.is_empty()
        {
            draft.models.insert(draft.backend, found.model.clone());
            test.settings = draft.clone();
            changed = true;
        }
        let test = self.test.as_ref().filter(|t| t.settings == *draft);
        let running = test.is_some_and(|t| t.found.is_none());
        let mut start = false;
        Stack::new().show(ui, |ui, _| {
            Row::new().show(ui, |ui, _| {
                start = Button::new(tl!("Test translation").to_string()).enabled(!running).show(ui).clicked();
                if running {
                    Spinner::new().label(tl!("Testing…").to_string()).show(ui);
                }
            });
            match test.and_then(|t| t.found.as_ref()).map(|found| &found.sample) {
                Some(Ok(sample)) => {
                    let line = i18n::fmt(tl!("It works: “{sample}” → “{translation}”"), &[("sample", SAMPLE), ("translation", sample)]);
                    Notice::new(Tone::Good, line).layout(NoticeLayout::Inline).show(ui);
                }
                Some(Err(error)) => {
                    Notice::new(Tone::Bad, explain(error)).layout(NoticeLayout::Inline).show(ui);
                }
                None => {}
            }
            caption(ui, disclosure(draft));
        });
        if start {
            self.start_test(draft);
        }
        changed
    }

    /// Draws the popup and returns what was chosen in it.
    fn popup(&self, ui: &mut Ui) -> Option<Pick> {
        let popup = self.popup.as_ref()?;
        let mut pick = None;
        let mut open = true;
        let popover = Popover::new(tl!("Translation").to_string(), Bind::bound(&mut open))
            .at_point(popup.at)
            .max_width(LeastWidth::Popover)
            .dismiss(Dismiss::new().focus_left(false));
        popover.show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                let done = popup.answer.as_ref().and_then(|a| a.as_ref().ok());
                let target = done.map_or_else(|| popup.request.expected(), |t| t.target);
                Row::new().show(ui, |ui, _| {
                    let from = match done.and_then(|t| t.source) {
                        Some(source) => i18n::fmt(tl!("{language} (detected)"), &[("language", tl!(source.name))]),
                        None => tl!("Detected language").to_string(),
                    };
                    Text::new(from).show(ui);
                    Text::new("→").show(ui);
                    let entries = language_entries();
                    let select = Select::new(tl!("Translate into").to_string(), Bind::given(target.code), &entries).id_salt("target").show(ui);
                    if let Some(chosen) = select.events.landed().and_then(|code| translate::language(code)).filter(|chosen| *chosen != target) {
                        pick = Some(Pick::Target(chosen));
                    }
                });
                match &popup.answer {
                    None => {
                        Row::new().show(ui, |ui, _| {
                            Spinner::new().show(ui);
                            Text::new(tl!("Translating…").to_string()).show(ui);
                        });
                    }
                    Some(Ok(done)) => {
                        // Above or below the words there is at least half the window; the rest of the popup needs its part.
                        let most = (ui.ctx().content_rect().height() * 0.5 - POPUP_REST).max(POPUP_REST / 2.0);
                        Stack::new().scroll(Scroll::vertical()).room_height(most).show(ui, |ui, _| Text::new(done.text.clone()).show(ui));
                        if done.cut {
                            let line = tl!("The selection is long: only its first {n} characters were translated.");
                            caption(ui, i18n::fmt(line, &[("n", &translate::MAX_CHARS.to_string())]));
                        }
                    }
                    Some(Err(error)) => {
                        Notice::new(Tone::Bad, explain(error)).layout(NoticeLayout::Inline).show(ui);
                    }
                }
                caption(ui, credit(self.settings.backend));
                Row::new().show(ui, |ui, _| {
                    // Named by its place, so a button keeps the keyboard focus when its label changes.
                    let mut button = |ui: &mut Ui, place: &str, label: &str, chosen: Pick| {
                        if Button::new(label.to_string()).id_salt(place).show(ui).clicked() {
                            pick = Some(chosen);
                        }
                    };
                    match &popup.answer {
                        Some(Ok(_)) => button(ui, "first", if popup.copied { tl!("Copied") } else { tl!("Copy") }, Pick::Copy),
                        Some(Err(_)) => button(ui, "first", tl!("Try again"), Pick::Retry),
                        None => {}
                    }
                    button(ui, "settings", tl!("Settings"), Pick::Settings);
                    button(ui, "close", tl!("Close"), Pick::Close);
                });
            });
        });
        if open { pick } else { Some(Pick::Close) }
    }
}

impl PdfCraftApp {
    /// Translates the words selected in view `index`, in a popup at `at`. With no translator set up yet it
    /// opens the settings first.
    pub(crate) fn translate_selection(&mut self, index: usize, at: Pos2) {
        let Some(id) = self.views.get(index).map(|v| v.id) else { return };
        if !self.may_copy(id) {
            return;
        }
        let Some(text) = self.views.get(index).and_then(crate::DocView::selected_text) else {
            self.notify_tr("The selected pages are still being read. Try again in a moment.");
            return;
        };
        let request = Request { text, target: None, native: native(&self.translating.settings) };
        if self.translating.settings.ready() {
            self.translating.start(id, request, at);
        } else {
            self.translating.waiting = Some((id, request, at));
            self.open_preferences_at(PAGE);
        }
    }

    /// Takes finished translations and shows the popup while there is one.
    pub(crate) fn show_translation(&mut self, ui: &mut Ui) {
        if self.preferences.is_none()
            && let Some((doc, request, at)) = self.translating.waiting.take()
            && self.translating.settings.ready()
        {
            let native = native(&self.translating.settings);
            self.translating.start(doc, Request { native, ..request }, at);
        }
        let shown = self.active.and_then(|i| self.views.get(i)).map(|view| view.id);
        if self.translating.popup.as_ref().is_some_and(|popup| Some(popup.doc) != shown) {
            self.translating.close_popup();
        }
        self.translating.take_answers(ui.ctx());
        let Some(pick) = self.translating.popup(ui) else { return };
        let Some(popup) = self.translating.popup.as_mut() else { return };
        match pick {
            Pick::Target(target) => {
                let (doc, request, at) = (popup.doc, Request { target: Some(target), ..popup.request.clone() }, popup.at);
                self.translating.start(doc, request, at);
            }
            Pick::Retry => {
                let (doc, request, at) = (popup.doc, popup.request.clone(), popup.at);
                self.translating.start(doc, request, at);
            }
            Pick::Copy => {
                if let Some(Ok(done)) = &popup.answer {
                    let text = done.text.clone();
                    let copied = self.put_text(&text);
                    if let Some(popup) = self.translating.popup.as_mut() {
                        popup.copied = copied;
                    }
                }
            }
            Pick::Settings => {
                self.translating.waiting = Some((popup.doc, popup.request.clone(), popup.at));
                self.translating.close_popup();
                self.open_preferences_at(PAGE);
            }
            Pick::Close => self.translating.close_popup(),
        }
    }
}
