//! The hotkey of Edit ▸ Take a snapshot: one chord the user records in a small dialog. It is an override in the
//! window's keymap, so it runs the command as any other shortcut does, and only while PdfCraft is in front.

use std::path::PathBuf;
use std::sync::Arc;

use craft::behavior::{Input, Metrics, Sense};
use craft::keymap::{Chord, Key, Mods, Overrides, Platform};
use craft::menu::{Node, Standard};
use craft::theme::Stateful;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{
    Access, Bind, Common, Component, Cx, Focus as _, MeasureCx, NoValue, Outcome, Props as _, Role, Show as _, ShowContainer as _,
};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Kbd, Shade, Text};
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::focus::{self, FocusTarget, KeyUse};
use craft::ui::style::{ComponentStyle, FocusLook, StyleCx, SurfaceKind, SurfaceLook, TypeRole};
use egui::{Align, Align2, Layout, Rect, Response, Ui, UiBuilder, Vec2, vec2};

use crate::PdfCraftApp;
use crate::commands::{
    ACTUAL_SIZE, COPY, FIND_NEXT, FIND_PREV, FIRST_PAGE, FIT_WIDTH, LAST_PAGE, PAGE_LEVEL, PAGE_NEXT, PAGE_PREV, ROTATE_CCW, ROTATE_CW, SELECT_ALL,
    ZOOM_IN, ZOOM_OUT,
};

pub(crate) const SNAPSHOT: &str = "edit.snapshot";
const FILE: &str = "hotkeys.json";
/// The body's width, the least a dialog's may be, and the height of the box the keys are shown in.
const WIDTH: f32 = 380.0;
const BOX: f32 = 56.0;

/// The recorded hotkeys, and the dialog that records them while it is open.
#[derive(Default)]
pub struct Hotkeys {
    /// The same `Arc` until a hotkey changes: the keymap is rebuilt with a new one.
    overrides: Arc<Overrides>,
    /// The folder they are saved in; `None` where files are not kept.
    dir: Option<PathBuf>,
    recording: Option<Recording>,
}

/// The open dialog.
struct Recording {
    stage: Stage,
    /// The box still has to take the focus: the button that started the recording had it.
    grab: bool,
    /// The status last read out.
    announced: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Stage {
    /// Waiting for the first keys.
    Listening,
    /// The last keys can't be used; waiting for others.
    Refused(Chord, Verdict),
    /// The hotkey couldn't be written; the old one stays.
    NotSaved(Chord),
    Set(Chord),
}

/// Whether a chord can be the snapshot hotkey.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Free,
    NeedsModifier,
    /// Something in PdfCraft has it, by the name the menus give it.
    UsedBy(String),
    /// The operating system takes it before the app sees it.
    Reserved,
}

impl Hotkeys {
    /// The hotkeys saved in `dir`; a missing or broken file has none.
    pub fn load(dir: PathBuf) -> Self {
        let saved: Overrides = std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let chord = saved.get(SNAPSHOT).and_then(|texts| texts.first()).and_then(|text| Chord::parse(text).ok());
        Hotkeys { overrides: Arc::new(overrides(chord)), dir: Some(dir), recording: None }
    }

    pub fn snapshot(&self) -> Option<Chord> {
        self.overrides.get(SNAPSHOT)?.first().and_then(|text| Chord::parse(text).ok())
    }

    /// Saves the hotkey, or that there is none, and uses it from the next frame. After an error the old one stays.
    pub fn set(&mut self, chord: Option<Chord>) -> std::io::Result<()> {
        let next = overrides(chord);
        let dir = self.dir.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
        std::fs::create_dir_all(dir)?;
        let text = serde_json::to_vec_pretty(&next).map_err(std::io::Error::other)?;
        let partial = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
        std::fs::write(&partial, text)?;
        std::fs::rename(&partial, dir.join(FILE)).inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })?;
        self.overrides = Arc::new(next);
        Ok(())
    }

    pub(crate) fn overrides(&self) -> Arc<Overrides> {
        Arc::clone(&self.overrides)
    }

    /// Whether the dialog is open: every key is its own then.
    pub(crate) fn is_open(&self) -> bool {
        self.recording.is_some()
    }

    /// Opens the dialog: on the hotkey there is, or recording the first one.
    pub(crate) fn open(&mut self) {
        let stage = self.snapshot().map_or(Stage::Listening, Stage::Set);
        self.recording = Some(Recording { stage, grab: true, announced: String::new() });
    }
}

fn overrides(chord: Option<Chord>) -> Overrides {
    let mut overrides = Overrides::new();
    if let Some(chord) = chord {
        overrides.insert(SNAPSHOT, vec![chord.portable()]);
    }
    overrides
}

/// Whether `chord` can be the snapshot hotkey, or what has it already.
pub fn check(app: &PdfCraftApp, ctx: &egui::Context, chord: &Chord) -> Verdict {
    let platform = Platform::of_egui(ctx.os());
    let chord = chord.effective(platform);
    let same = |other: Chord| other.effective(platform) == chord;
    if craft::keymap::reserved::system(platform).into_iter().any(same) {
        return Verdict::Reserved;
    }
    if !(chord.mods.cmd || chord.mods.ctrl || chord.mods.alt || chord.is_function_key()) {
        return Verdict::NeedsModifier;
    }
    if let Some(keymap) = craft::ui::runtime::commands::keymap(ctx)
        && let Some(holder) = keymap.holders(&chord).into_iter().find(|c| c.id != SNAPSHOT)
    {
        let own = || keymap.catalog().iter().find(|def| def.command == holder).map(|def| def.label.clone());
        let name = match crate::commands::english_label(&holder.id) {
            Some(_) => crate::commands::control_label(&holder.id),
            None => own().unwrap_or_else(|| holder.id.clone()),
        };
        return Verdict::UsedBy(name);
    }
    if platform.is_mac()
        && let Some(name) = app.native_bar(ctx).bar.menus.iter().find_map(|menu| in_menu(&menu.children, &same))
    {
        return Verdict::UsedBy(name);
    }
    // The keys the page view handles itself, as Help ▸ Keyboard shortcuts names them.
    let page_view = [
        (FIND_NEXT, tl!("Next / previous match")),
        (FIND_PREV, tl!("Next / previous match")),
        (COPY, tl!("Copy selected text")),
        (ACTUAL_SIZE, tl!("Actual size")),
        (PAGE_LEVEL, tl!("Zoom to page level")),
        (FIT_WIDTH, tl!("Fit to width")),
        (ZOOM_IN, tl!("Zoom in")),
        (ZOOM_OUT, tl!("Zoom out")),
        (ROTATE_CW, tl!("Rotate view")),
        (ROTATE_CCW, tl!("Rotate view")),
        (FIRST_PAGE, tl!("First / last page")),
        (LAST_PAGE, tl!("First / last page")),
        (PAGE_PREV, tl!("Previous / next page")),
        (PAGE_NEXT, tl!("Previous / next page")),
        (SELECT_ALL, tl!("Select all")),
    ];
    if let Some((_, name)) = page_view.iter().find(|(key, _)| crate::menus::chord(*key).is_some_and(same)) {
        return Verdict::UsedBy((*name).to_owned());
    }
    if craft::keymap::text_editing_chords(platform).iter().copied().any(same) {
        return Verdict::UsedBy(tl!("editing text").to_owned());
    }
    Verdict::Free
}

/// The label of the item that shows a shortcut `same` accepts.
fn in_menu(nodes: &[Node], same: &impl Fn(Chord) -> bool) -> Option<String> {
    nodes.iter().find_map(|node| match node {
        Node::Item(item) if item.command.id != SNAPSHOT => item.shortcut.is_some_and(same).then(|| item.label.clone()),
        Node::Submenu { children, .. } => in_menu(children, same),
        // AppKit gives its own Minimize this key.
        Node::Standard { kind: Standard::Minimize, label, .. } => same(Chord::new(Mods::CMD, Key::M)).then(|| label.clone()),
        _ => None,
    })
}

/// What a pass of the dialog asks for.
enum Ask {
    Listen,
    Remove,
    Close,
}

/// Shows the dialog while it is open.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut Ui) {
    let Some(Recording { mut stage, mut grab, mut announced }) = app.hotkeys.recording.take() else { return };
    let ctx = ui.ctx().clone();
    let platform = Platform::of_egui(ctx.os());
    let (status, tone) = status(&stage, platform);
    if status != announced {
        announce(&ctx, &status, Politeness::Assertive);
        announced.clone_from(&status);
    }
    let (mut open, mut ask, mut pressed) = (true, None, Vec::new());
    let top = ctx.content_rect().center_top() + vec2(0.0, 96.0);
    Dialog::new(tl!("Snapshot hotkey")).opened(Bind::bound(&mut open)).first_place(top, Align2::CENTER_TOP).show(ui, |ui, _| {
        // A box of its own, or the rule and the footer would take all the room a dialog may have.
        let room = Rect::from_min_size(ui.cursor().min, vec2(WIDTH, ui.available_height()));
        ui.scope_builder(UiBuilder::new().max_rect(room).layout(Layout::top_down(Align::Min)), |ui| {
            Text::new(status.clone()).role(TypeRole::Heading).tone(tone).show(ui);
            let keys = match &stage {
                Stage::Listening => held(ui, platform),
                Stage::Refused(chord, _) | Stage::NotSaved(chord) | Stage::Set(chord) => parts(*chord, platform),
            };
            let (_, area) = ui.allocate_space(vec2(WIDTH, BOX));
            if !matches!(stage, Stage::Set(_)) {
                let out = Recorder { common: Common::new(), keys: keys.join(" "), grab, chords: Vec::new(), escaped: false }.label(tl!("New hotkey"));
                let out = out.show_at(ui, area);
                grab &= !out.response.has_focus();
                pressed.extend(out.chords);
                if out.escaped {
                    ask = Some(Ask::Close);
                }
            }
            keycaps(ui, area, &keys);
            ui.horizontal(|ui| {
                let hint = match &stage {
                    Stage::Listening if platform.is_mac() => tl!("Include ⌘, ⌃ or ⌥"),
                    Stage::Listening => tl!("Include Ctrl or Alt"),
                    Stage::Refused(..) | Stage::NotSaved(_) => tl!("Discard or record a new hotkey"),
                    Stage::Set(_) => "",
                };
                if !hint.is_empty() {
                    Text::new(hint).show(ui);
                }
                match &stage {
                    Stage::Listening => {}
                    Stage::Refused(..) | Stage::NotSaved(_) => {
                        if Button::new(tl!("Discard")).show(ui).clicked() {
                            ask = Some(Ask::Listen);
                        }
                    }
                    Stage::Set(_) => {
                        if Button::new(tl!("Record again")).show(ui).clicked() {
                            ask = Some(Ask::Listen);
                        }
                        if Button::new(tl!("Remove")).show(ui).clicked() {
                            ask = Some(Ask::Remove);
                        }
                    }
                }
            });
            Text::new(tl!("Works while PdfCraft is in front.")).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            ui.separator();
            ui.horizontal(|ui| {
                Text::new(crate::commands::control_label(SNAPSHOT)).shade(Shade::Muted).show(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Kbd::new(crate::i18n::key_name("Esc")).keycap(true).show(ui);
                    if Button::new(tl!("Close")).show(ui).clicked() {
                        ask = Some(Ask::Close);
                    }
                });
            });
        });
    });
    for chord in pressed {
        stage = match check(app, &ctx, &chord) {
            Verdict::Free => {
                if app.hotkeys.set(Some(chord)).is_ok() {
                    Stage::Set(chord)
                } else {
                    Stage::NotSaved(chord)
                }
            }
            refused => Stage::Refused(chord, refused),
        };
        ctx.request_repaint();
        if matches!(stage, Stage::Set(_)) {
            break;
        }
    }
    match ask {
        Some(Ask::Close) => open = false,
        Some(Ask::Listen) => (stage, grab) = (Stage::Listening, true),
        Some(Ask::Remove) => {
            if app.hotkeys.set(None).is_ok() {
                (stage, grab) = (Stage::Listening, true);
            } else if let Some(chord) = app.hotkeys.snapshot() {
                stage = Stage::NotSaved(chord);
            }
        }
        None => {}
    }
    if open {
        app.hotkeys.recording = Some(Recording { stage, grab, announced });
    }
}

fn status(stage: &Stage, platform: Platform) -> (String, Tone) {
    match stage {
        Stage::Listening => (tl!("Press the keys you want").to_owned(), Tone::Neutral),
        Stage::Refused(_, Verdict::UsedBy(name)) => (crate::i18n::fmt(tl!("Used by {name}"), &[("name", name)]), Tone::Bad),
        Stage::Refused(_, Verdict::Reserved) if platform.is_mac() => (tl!("Used by macOS").to_owned(), Tone::Bad),
        Stage::Refused(_, Verdict::Reserved) => (tl!("Used by the system").to_owned(), Tone::Bad),
        Stage::Refused(..) if platform.is_mac() => (tl!("Add ⌘, ⌃ or ⌥").to_owned(), Tone::Bad),
        Stage::Refused(..) => (tl!("Add Ctrl or Alt").to_owned(), Tone::Bad),
        Stage::NotSaved(_) => (tl!("Couldn't save the hotkey").to_owned(), Tone::Bad),
        Stage::Set(_) => (tl!("Hotkey set").to_owned(), Tone::Neutral),
    }
}

/// The modifiers held right now.
fn held(ui: &Ui, platform: Platform) -> Vec<String> {
    let mods = ui.input(|i| Mods::from_egui(&i.modifiers, platform));
    mods.parts(platform).into_iter().map(crate::i18n::key_name).map(Into::into).collect()
}

fn parts(chord: Chord, platform: Platform) -> Vec<String> {
    chord.parts_for(platform, &craft::keymap::Layout::default()).iter().map(|key| crate::i18n::key_name(key).to_string()).collect()
}

/// The keys side by side in the middle of `area`.
fn keycaps(ui: &mut Ui, area: Rect, keys: &[String]) {
    // As wide as the row was the last time it was shown.
    let id = ui.scope_id().with("keycaps");
    let known: Option<(usize, f32)> = ui.data(|d| d.get_temp(id));
    let width = known.filter(|(n, _)| *n == keys.len()).map_or(0.0, |(_, w)| w);
    let row = Rect::from_center_size(area.center(), vec2(width.max(1.0), 24.0));
    let mut row = ui.new_child(UiBuilder::new().id_salt("keycaps").max_rect(row).layout(Layout::left_to_right(Align::Center)));
    for (i, key) in keys.iter().enumerate() {
        Kbd::new(key.clone()).keycap(true).id_salt(i).show(&mut row);
    }
    let now = (keys.len(), row.min_rect().width());
    if known != Some(now) {
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_repaint();
    }
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
struct RecorderStyle {
    #[style(metrics)]
    metrics: Metrics,
    #[style(surface)]
    surface: SurfaceLook,
    #[style(focus)]
    focus: FocusLook,
}

/// The box that takes the keys, after the framework's own shortcut recorder, which only its editor can use. Reading
/// egui's events would come too late: a command's chord is taken before the interface runs. Unlike that recorder it
/// lets a bare Tab go, so the dialog's buttons can be reached.
#[derive(craft::ui::contract::Component)]
#[component(unregistered)]
struct Recorder {
    #[common]
    common: Common,
    /// What the box shows, for its accessible value.
    keys: String,
    grab: bool,
    chords: Vec<Chord>,
    escaped: bool,
}

#[derive(Debug)]
struct Recorded {
    response: Response,
    chords: Vec<Chord>,
    escaped: bool,
}

impl Outcome for Recorded {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

const ESCAPE: &[Chord] = &[Chord::plain(Key::Escape)];

impl Component for Recorder {
    const ROLE: Role = Role::BUTTON;
    const KEYS: KeyUse = KeyUse::of(Input::Pointer);
    const PARTS: bool = false;
    const OVERLAYS: bool = false;
    /// The line above says what the box is for, so its name needs no tooltip.
    const SHOWS_LABEL: bool = true;
    type Style = RecorderStyle;
    type Output = Recorded;

    fn keys(&self) -> KeyUse {
        KeyUse::RECORDER.with_claims(ESCAPE)
    }

    fn style(cx: &StyleCx<'_>, _: RecorderStyleKey) -> RecorderStyle {
        let well = cx.surface(SurfaceKind::Well);
        let fill = Stateful::new(cx.color(cx.tokens.color.surface.sunken));
        RecorderStyle { metrics: Metrics::new(), surface: SurfaceLook::new(fill).kind(SurfaceKind::Well).radius(well.radius), focus: cx.focus_look() }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::CLICK | Sense::FOCUS
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        // Also when the click that dropped the focus was beside every control.
        if self.grab && !cx.response.has_focus() || cx.response.ctx.memory(|m| m.focused()).is_none() {
            focus::request(&cx.response.ctx, FocusTarget::Id(cx.response.id));
        }
        self.chords.extend(cx.intents().take_chords());
        self.escaped = cx.take_claimed(ESCAPE[0]);
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.value(self.keys.clone());
    }

    fn finish(self, cx: Cx<'_, Self>) -> Recorded {
        Recorded { response: cx.response.clone(), chords: self.chords, escaped: self.escaped }
    }
}
