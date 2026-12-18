//! Design tokens and egui style (plan/acrobat/02-ui-ux.md §1: neutral chrome, white panels,
//! one blue accent; Dark Gray keeps pages white). Every custom widget reads `Tokens::get`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use egui::epaint::text::{FallbackAlign, FontTweak, HintingTarget, SmoothHinting};
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Rect, Response, Stroke, Vec2, Visuals};
use pidf_ui_common::color::Rgba;
use pidf_ui_common::palette::{self, Base, Palette};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ThemeKind {
    #[default]
    Light,
    Dark,
}

/// The saved user choice, independent of the light/dark colours currently displayed. A fresh
/// install follows the system (#1248); a desktop that says nothing gets Light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    /// The colours to draw. `system` is what the operating system says, `None` when it says
    /// nothing; `fallback` is supplied by the caller. PiDF uses Light for an unknown desktop.
    pub fn resolve(self, system: Option<bool>, fallback: ThemeKind) -> ThemeKind {
        match self {
            Self::Light => ThemeKind::Light,
            Self::Dark => ThemeKind::Dark,
            Self::System => match system {
                Some(true) => ThemeKind::Dark,
                Some(false) => ThemeKind::Light,
                None => fallback,
            },
        }
    }
}

/// The built-in palette a theme kind draws with.
pub fn base_of(kind: ThemeKind) -> Base {
    match kind {
        ThemeKind::Light => Base::Light,
        ThemeKind::Dark => Base::Dark,
    }
}

/// The theme kind (light or dark styling) a palette base draws as.
pub fn kind_of(base: Base) -> ThemeKind {
    match base {
        Base::Light => ThemeKind::Light,
        Base::Dark => ThemeKind::Dark,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub kind: ThemeKind,
    /// Title/tab strip.
    pub titlebar: Color32,
    /// Mode bar, panels.
    pub chrome: Color32,
    pub panel: Color32,
    /// Document area behind pages.
    pub pasteboard: Color32,
    pub card: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    pub icon: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub selected: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub accent_soft: Color32,
    pub field: Color32,
    pub badge_new: Color32,
    pub page_shadow: Color32,
    pub radius: u8,
}

impl Tokens {
    /// The built-in palette for `kind` (`pidf_ui_common::palette`, shared with theme files).
    pub fn for_kind(kind: ThemeKind) -> Self {
        Self::from_palette(kind, &Palette::builtin(base_of(kind)), palette::DEFAULT_RADIUS)
    }

    /// Tokens from a palette. Destructured without `..`, so a colour added on either side is a
    /// compile error here rather than a token that silently keeps its default.
    pub fn from_palette(kind: ThemeKind, p: &Palette, radius: u8) -> Self {
        let Palette {
            titlebar,
            chrome,
            panel,
            pasteboard,
            card,
            border,
            divider,
            text,
            text_muted,
            text_faint,
            icon,
            hover,
            pressed,
            selected,
            accent,
            accent_text,
            accent_soft,
            field,
            badge_new,
            page_shadow,
        } = *p;
        let c = |x: Rgba| Color32::from_rgb(x.r, x.g, x.b);
        Self {
            kind,
            titlebar: c(titlebar),
            chrome: c(chrome),
            panel: c(panel),
            pasteboard: c(pasteboard),
            card: c(card),
            border: c(border),
            divider: c(divider),
            text: c(text),
            text_muted: c(text_muted),
            text_faint: c(text_faint),
            icon: c(icon),
            hover: c(hover),
            pressed: c(pressed),
            selected: c(selected),
            accent: c(accent),
            accent_text: c(accent_text),
            accent_soft: c(accent_soft),
            field: c(field),
            badge_new: c(badge_new),
            // The one translucent token.
            page_shadow: Color32::from_rgba_unmultiplied(page_shadow.r, page_shadow.g, page_shadow.b, page_shadow.a),
            radius: radius.min(palette::RADIUS_MAX),
        }
    }

    /// Tokens for a theme file (already validated and corrected by `pidf_ui_common`).
    pub fn from_theme(theme: &pidf_ui_common::theme::Theme) -> Self {
        Self::from_palette(kind_of(theme.spec.base), &theme.palette, theme.radius)
    }

    /// Return the cached theme tokens, falling back to the light palette before the first apply.
    pub fn get(ctx: &egui::Context) -> Self {
        ctx.data(|d| d.get_temp::<Tokens>(egui::Id::unique("pidf-theme"))).unwrap_or_else(|| Self::for_kind(ThemeKind::Light))
    }

    pub fn dark(&self) -> bool {
        self.kind == ThemeKind::Dark
    }
}

/// Hover and press amounts for chrome controls. The wash eases in; holding the pointer
/// darkens it and drops the content one pixel, so a click reads as a key settling.
#[derive(Clone, Copy, Debug)]
pub struct Press {
    pub hover: f32,
    pub down: f32,
}

impl Press {
    pub fn track(ui: &egui::Ui, resp: &Response) -> Self {
        let hot = resp.hovered() || resp.is_pointer_button_down_on();
        let ease = egui::emath::easing::quadratic_out;
        // With animation effects off the wash and the press are simply there.
        let (hover, down) = if crate::motion::animated(ui.ctx()) { (0.12, 0.06) } else { (0.0, 0.0) };
        Self {
            hover: ui.ctx().animate_bool_with_time_and_easing(resp.id.with("chrome-hover"), hot, hover, ease),
            down: ui.ctx().animate_bool_with_time_and_easing(resp.id.with("chrome-down"), resp.is_pointer_button_down_on(), down, ease),
        }
    }

    pub fn fill(self, rest: Color32, hover: Color32, pressed: Color32) -> Color32 {
        rest.lerp_to_gamma(hover, self.hover).lerp_to_gamma(pressed, self.down)
    }

    /// One pixel down at a full press.
    pub fn offset(self) -> Vec2 {
        Vec2::new(0.0, self.down)
    }

    /// The colour [`Self::wash`] paints.
    pub fn wash_color(self, t: &Tokens, selected: bool) -> Color32 {
        if selected {
            self.fill(t.accent_soft, t.accent_soft.lerp_to_gamma(t.accent, 0.16), t.selected)
        } else {
            self.fill(Color32::TRANSPARENT, t.hover, t.pressed)
        }
    }

    /// Soft wash behind a control. `selected` keeps the accent fill.
    pub fn wash(self, ui: &egui::Ui, rect: Rect, radius: impl Into<CornerRadius>, selected: bool) {
        let fill = self.wash_color(&Tokens::get(ui.ctx()), selected);
        if fill.a() > 0 {
            ui.painter().rect_filled(rect, radius, fill);
        }
    }
}

/// Pointing hand, the cursor for a control that clicks.
pub fn hand(resp: Response) -> Response {
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn install_fonts(ctx: &egui::Context) {
    install_fonts_for(ctx, CjkPreference::Default, &UiFont::Inter, None);
}

/// The interface language's claim on the CJK fallback faces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CjkPreference {
    /// Japanese faces first (every non-Chinese language).
    #[default]
    Default,
    SimplifiedChinese,
    TraditionalChinese,
}

impl CjkPreference {
    /// The preference for a UI language code (`zh-hans`, `zh-hant`, anything else).
    pub fn for_language(code: &str) -> Self {
        match code {
            "zh-hans" => Self::SimplifiedChinese,
            "zh-hant" => Self::TraditionalChinese,
            _ => Self::Default,
        }
    }
}

/// Install the interface fonts with the CJK fallback order for the UI language (Chinese
/// first for Chinese, Japanese first otherwise) and `ui_font` as the interface's face. Call it
/// when either changes; the new faces take effect next frame.
///
/// For a family installed on this machine, `installed` holds its regular, medium and semibold
/// faces once they have been read and checked; without them the interface stays in Inter.
pub fn install_fonts_for(ctx: &egui::Context, cjk: CjkPreference, ui_font: &UiFont, installed: Option<&[std::sync::Arc<FontData>; 3]>) {
    let mut fonts = installed_font_definitions(cjk);
    if let (UiFont::Installed(_), Some(faces)) = (ui_font, installed) {
        for (name, face) in INSTALLED_FACES.iter().zip(faces) {
            fonts.font_data.insert((*name).to_owned(), face.clone());
        }
    }
    ui_font.apply(&mut fonts);
    ctx.set_fonts(fonts);
}

/// Preferences ▸ Appearance ▸ Interface font: the faces the interface can be drawn in. First the
/// faces this build ships under an allowed licence (AGENTS.md §1.2–1.4): Inter, the interface's
/// own; Ubuntu Light and Hack, which egui bundles (`ATTRIBUTION.toml`, `epaint_default_fonts`);
/// JetBrains Mono, the code face; and BIZ UDPGothic, from the craft-fonts build input when the
/// build has it. A new shipped face goes into craft-fonts first, never into this repository.
///
/// Then any family installed on this machine ([`UiFont::Installed`]), read at runtime to draw the
/// interface and never embedded or shipped (`platform/system_fonts/families.rs`).
///
/// Saved as text: the shipped faces by the names settings have always used (`inter`, `ubuntu`,
/// `biz-udp-gothic`, `jetbrains-mono`, `hack`), an installed family as `installed:` and its name
/// ([`INSTALLED_PREFIX`], the first and so far only version of that form).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UiFont {
    #[default]
    Inter,
    Ubuntu,
    BizUdpGothic,
    JetBrainsMono,
    Hack,
    /// A family installed on this machine, by its name. Drawn once its files are read; until then,
    /// and on a machine that doesn't have it, the interface is drawn in Inter and the name is kept.
    Installed(String),
}

/// How an installed family's name is saved: `installed:Calibri`.
pub const INSTALLED_PREFIX: &str = "installed:";

/// The longest installed family name kept (a settings file is untrusted input).
pub const MAX_FAMILY_NAME: usize = 128;

/// The names [`UiFont::apply`] gives an installed family's regular, medium and semibold faces in
/// the font definitions.
pub const INSTALLED_FACES: [&str; 3] = ["installed-regular", "installed-medium", "installed-semibold"];

impl UiFont {
    /// The faces this build may ship, in the order Preferences lists them.
    pub const ALL: [UiFont; 5] = [UiFont::Inter, UiFont::Ubuntu, UiFont::BizUdpGothic, UiFont::JetBrainsMono, UiFont::Hack];

    /// The face's name, as Preferences shows it (a typeface's name, never translated).
    pub fn label(&self) -> &str {
        match self {
            UiFont::Inter => "Inter",
            UiFont::Ubuntu => "Ubuntu Light",
            UiFont::BizUdpGothic => "BIZ UDPGothic",
            UiFont::JetBrainsMono => "JetBrains Mono",
            UiFont::Hack => "Hack",
            UiFont::Installed(name) => name,
        }
    }

    /// An installed family, if `name` is one that can be kept: trimmed, not empty, at most
    /// [`MAX_FAMILY_NAME`] characters and without control characters.
    pub fn installed(name: &str) -> Option<UiFont> {
        let name = name.trim();
        let ok = !name.is_empty() && name.chars().count() <= MAX_FAMILY_NAME && !name.chars().any(char::is_control);
        ok.then(|| UiFont::Installed(name.to_owned()))
    }

    /// How the choice is saved.
    pub fn saved(&self) -> String {
        match self {
            UiFont::Inter => "inter".into(),
            UiFont::Ubuntu => "ubuntu".into(),
            UiFont::BizUdpGothic => "biz-udp-gothic".into(),
            UiFont::JetBrainsMono => "jetbrains-mono".into(),
            UiFont::Hack => "hack".into(),
            UiFont::Installed(name) => format!("{INSTALLED_PREFIX}{name}"),
        }
    }

    /// The choice saved as `text`; `None` for anything else.
    pub fn from_saved(text: &str) -> Option<UiFont> {
        match text {
            "inter" => Some(UiFont::Inter),
            "ubuntu" => Some(UiFont::Ubuntu),
            "biz-udp-gothic" => Some(UiFont::BizUdpGothic),
            "jetbrains-mono" => Some(UiFont::JetBrainsMono),
            "hack" => Some(UiFont::Hack),
            other => other.strip_prefix(INSTALLED_PREFIX).and_then(UiFont::installed),
        }
    }

    /// The faces' names in the font definitions for regular, medium and semibold text. A face with
    /// one weight serves all three, as egui draws no synthetic bold.
    fn faces(&self) -> Option<[String; 3]> {
        let one = |name: &str| Some([name.to_owned(), name.to_owned(), name.to_owned()]);
        match self {
            UiFont::Inter => Some(["Inter".into(), "Inter-Medium".into(), "Inter-SemiBold".into()]),
            UiFont::Ubuntu => one("Ubuntu-Light"),
            UiFont::JetBrainsMono => one("JetBrainsMono"),
            UiFont::Hack => one("Hack"),
            UiFont::BizUdpGothic => {
                let faces = pidf_fonts::ui_japanese_fonts();
                let style = |s: &str| faces.iter().find(|f| f.family == "BIZ UDPGothic" && f.style == s).map(|f| f.name());
                let regular = style("Regular")?;
                let bold = style("Bold").unwrap_or_else(|| regular.clone());
                Some([regular.clone(), regular, bold])
            }
            UiFont::Installed(_) => Some(INSTALLED_FACES.map(str::to_owned)),
        }
    }

    /// Whether this build has the face (BIZ UDPGothic needs craft-fonts). An installed family is
    /// looked for on the machine instead, when the font list is read.
    pub fn available(&self) -> bool {
        self.faces().is_some()
    }

    /// The faces this build can offer, in [`Self::ALL`]'s order.
    pub fn offered() -> Vec<UiFont> {
        Self::ALL.into_iter().filter(UiFont::available).collect()
    }

    /// Make this the interface's face in `fonts`: first in the proportional family and in the
    /// medium and semibold ones, with Inter and the rest after it for the characters it lacks.
    /// Monospaced text keeps JetBrains Mono. Nothing changes for Inter, or for a face `fonts`
    /// doesn't hold (an installed family whose files haven't been read: [`install_fonts_for`]).
    pub fn apply(&self, fonts: &mut FontDefinitions) {
        if *self == UiFont::Inter {
            return;
        }
        let Some([regular, medium, semibold]) = self.faces() else { return };
        if [&regular, &medium, &semibold].iter().any(|name| !fonts.font_data.contains_key(name.as_str())) {
            return;
        }
        for (family, name) in
            [(FontFamily::Proportional, regular), (FontFamily::Name("medium".into()), medium), (FontFamily::Name("semibold".into()), semibold)]
        {
            let stack = fonts.families.entry(family).or_default();
            stack.retain(|n| *n != name);
            stack.insert(0, name);
        }
    }
}

impl serde::Serialize for UiFont {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.saved())
    }
}

impl<'de> serde::Deserialize<'de> for UiFont {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        UiFont::from_saved(&text).ok_or_else(|| serde::de::Error::custom("not an interface font"))
    }
}

/// The name of the installed face [`installed_font_definitions`] may add after the embedded ones.
pub const SYSTEM_FALLBACK: &str = "system-fallback";
/// The name of the installed Devanagari (Hindi) face [`installed_font_definitions`] may add.
pub const SYSTEM_DEVANAGARI_FALLBACK: &str = "system-devanagari-fallback";
/// The name of the installed Telugu face [`installed_font_definitions`] may add.
pub const SYSTEM_TELUGU_FALLBACK: &str = "system-telugu-fallback";
/// The name of the installed Sinhala face [`installed_font_definitions`] may add.
pub const SYSTEM_SINHALA_FALLBACK: &str = "system-sinhala-fallback";
/// The name of the installed Tamil face [`installed_font_definitions`] may add.
pub const SYSTEM_TAMIL_FALLBACK: &str = "system-tamil-fallback";
/// The name of the installed Hebrew face [`installed_font_definitions`] may add.
pub const SYSTEM_HEBREW_FALLBACK: &str = "system-hebrew-fallback";
/// The name of the installed Hangul (Korean) face [`installed_font_definitions`] may add.
pub const SYSTEM_HANGUL_FALLBACK: &str = "system-hangul-fallback";

/// Which installed face an interface language needs, given whether the build embeds a `Hans`
/// face.
///
/// A bundled `Hans` face serves Simplified Chinese, so the installed face stays last there. It
/// cannot serve Traditional Chinese: a Traditional interface keeps an installed `Hant` face
/// before the Japanese faces even when a Simplified-only face is embedded, or Traditional-only
/// characters would fall through to a Japanese face first.
#[cfg(not(target_arch = "wasm32"))]
fn installed_fallback_need(cjk: CjkPreference, has_embedded_hans: bool) -> crate::system_fonts::Need {
    use crate::system_fonts::Need;
    match cjk {
        CjkPreference::SimplifiedChinese if has_embedded_hans => Need::Other,
        CjkPreference::SimplifiedChinese => Need::Hans,
        CjkPreference::TraditionalChinese => Need::Hant,
        CjkPreference::Default => Need::Other,
    }
}

/// What [`install_fonts_for`] installs: [`font_definitions_for`], then, on desktop, one face
/// already installed on this machine. It only draws characters no embedded face has.
///
/// - In a Simplified Chinese interface built without an embedded `Hans` face (#826), it is a
///   Simplified Chinese system face (Microsoft YaHei, PingFang SC, …), placed before the Japanese
///   craft-fonts faces: they lack hundreds of the catalog's characters (欢, 导, 签, …), and one
///   line drawn from two faces with different vertical metrics would not sit on one baseline.
/// - A Traditional Chinese interface always uses an installed `Hant` face before the Japanese
///   faces, even when a Simplified-only `Hans` face is embedded: that face cannot supply
///   Traditional-only characters (說, 體, …).
/// - Otherwise it is the last fallback of every family (an Arabic file name in a build without
///   craft-fonts).
///
/// Installed Devanagari, Telugu, Sinhala, Tamil, Hebrew and Hangul faces, when there are, end
/// every family just before that one, so Hindi, Telugu (#1531), Sinhala and Tamil (#1688) and
/// Korean text, such as a file name or a tab title, and Hebrew file names (#586) draw in a build
/// without such faces.
///
/// `PIDF_SYSTEM_FONTS=0` leaves them out.
pub fn installed_font_definitions(cjk: CjkPreference) -> FontDefinitions {
    #[cfg_attr(target_arch = "wasm32", expect(unused_mut))]
    let mut fonts = font_definitions_for(cjk == CjkPreference::SimplifiedChinese);
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::system_fonts::{Need, fallback};
        // Before the general installed face, which stays the last fallback outside Chinese.
        for (name, data) in [
            (SYSTEM_DEVANAGARI_FALLBACK, crate::system_fonts::devanagari_fallback()),
            (SYSTEM_TELUGU_FALLBACK, crate::system_fonts::telugu_fallback()),
            (SYSTEM_SINHALA_FALLBACK, crate::system_fonts::sinhala_fallback()),
            (SYSTEM_TAMIL_FALLBACK, crate::system_fonts::tamil_fallback()),
            (SYSTEM_HEBREW_FALLBACK, crate::system_fonts::hebrew_fallback()),
            (SYSTEM_HANGUL_FALLBACK, crate::system_fonts::hangul_fallback()),
        ] {
            let Some(data) = data else { continue };
            fonts.font_data.insert(name.to_owned(), data);
            for stack in fonts.families.values_mut() {
                stack.push(name.to_owned());
            }
        }
        let need = installed_fallback_need(cjk, !pidf_fonts::ui_chinese_fonts().is_empty());
        if let Some(data) = fallback(need) {
            fonts.font_data.insert(SYSTEM_FALLBACK.to_owned(), data);
            let japanese: Vec<String> = pidf_fonts::ui_japanese_fonts().iter().map(|f| f.name()).collect();
            for stack in fonts.families.values_mut() {
                let at = match need {
                    Need::Other => None,
                    Need::Hans | Need::Hant => stack.iter().position(|n| japanese.contains(n)),
                };
                stack.insert(at.unwrap_or(stack.len()), SYSTEM_FALLBACK.to_owned());
            }
        }
    }
    fonts
}

/// The interface fonts: Inter (and JetBrains Mono for code) first, then egui's defaults, then
/// the CJK, Arabic, Telugu, Hebrew and Thai faces of the optional craft-fonts build input as the
/// last fallback in every family. Without craft-fonts there is no Japanese, Chinese, Arabic,
/// Telugu, Hebrew or Thai face here.
pub fn font_definitions() -> FontDefinitions {
    font_definitions_for(false)
}

/// [`font_definitions`] with the CJK fallback order for the UI language. Simplified Chinese
/// must come first in Chinese mode: otherwise shared characters render in the Japanese face
/// while Simplified-only characters (e.g. U+6B22 欢) fall through to the Chinese face, and
/// the mixed vertical metrics sink them below the line.
pub fn font_definitions_for(prefer_hans: bool) -> FontDefinitions {
    font_definitions_for_platform(prefer_hans, current_font_policy_platform())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontPolicyPlatform {
    Windows,
    Other,
}

fn current_font_policy_platform() -> FontPolicyPlatform {
    if cfg!(target_os = "windows") { FontPolicyPlatform::Windows } else { FontPolicyPlatform::Other }
}

fn primary_font_tweak(platform: FontPolicyPlatform, name: &str) -> FontTweak {
    let mut tweak = FontTweak::default();
    if platform == FontPolicyPlatform::Windows && name == "JetBrainsMono" {
        tweak.hinting_target = HintingTarget::Smooth(SmoothHinting { symmetric_rendering: false, ..SmoothHinting::default() });
    }
    tweak
}

/// `data` with its glyphs placed on the row's baseline (#1676). epaint 0.37 otherwise centres a
/// fallback face's line box on the primary's, so Chinese next to Latin in one label sits higher or
/// lower than the Latin by a few percent of the font size, depending on the installed or embedded
/// face (PingFang, Microsoft JhengHei, LXGW WenKai Lite…). `FallbackAlign::Baseline` makes epaint
/// position every face's glyphs from the primary face's ascent, which is exactly the existing
/// baseline-alignment intent without metric-derived offsets that go stale across egui versions.
pub(crate) fn on_interface_baseline(mut data: FontData) -> FontData {
    data.tweak.fallback_align = FallbackAlign::Baseline;
    data
}

fn font_definitions_for_platform(prefer_hans: bool, platform: FontPolicyPlatform) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        let data = FontData::from_static(bytes);
        let data = if ["Inter", "Inter-Medium", "Inter-SemiBold", "JetBrainsMono"].contains(&name) {
            data.tweak(primary_font_tweak(platform, name))
        } else {
            on_interface_baseline(data)
        };
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
    };
    // Shared with typed signatures' fallback glyphs, so the font is embedded once.
    add(&mut fonts, "Inter", pidf_fonts::INTER_REGULAR);
    add(&mut fonts, "Inter-Medium", include_bytes!("../../../assets/fonts/Inter-Medium.ttf"));
    add(&mut fonts, "Inter-SemiBold", include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"));
    add(&mut fonts, "JetBrainsMono", include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf"));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "Inter".to_owned());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "JetBrainsMono".to_owned());
    // Keep missing Latin/Cyrillic letters in the app's own faces (for example Bulgarian ѝ,
    // absent from JetBrains Mono), before egui's defaults or optional system/CJK fallbacks.
    fonts.families.entry(FontFamily::Monospace).or_default().insert(1, "Inter".to_owned());
    // The same static bytes pidf-fonts uses for Japanese/Chinese text in PDFs: one copy, not two.
    for face in pidf_fonts::ui_cjk_fonts(prefer_hans) {
        let name = face.name();
        // Japanese and Chinese faces have distinct family names, so no collision here.
        if !fonts.font_data.contains_key(&name) {
            add(&mut fonts, &name, face.bytes);
        }
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.clone());
        }
    }
    // Arabic-script faces (file names, document titles), Telugu faces (the Telugu interface,
    // file names), Hebrew faces (file names, text being edited), Thai faces and Devanagari faces
    // (the Hindi interface) after the CJK ones; the ranges don't overlap.
    for face in pidf_fonts::ui_arabic_fonts()
        .into_iter()
        .chain(pidf_fonts::ui_telugu_fonts())
        .chain(pidf_fonts::ui_hebrew_fonts())
        .chain(pidf_fonts::ui_thai_fonts())
        .chain(pidf_fonts::ui_devanagari_fonts())
    {
        let name = face.name();
        if !fonts.font_data.contains_key(&name) {
            add(&mut fonts, &name, face.bytes);
        }
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let stack = fonts.families.entry(family).or_default();
            if !stack.contains(&name) {
                stack.push(name.clone());
            }
        }
    }
    // U+FFFD, which the app shows for text that isn't UTF-8, is in JetBrains Mono and in none of
    // Inter or egui's defaults. Last of the embedded faces, so it only draws what they all lack.
    fonts.families.entry(FontFamily::Proportional).or_default().push("JetBrainsMono".to_owned());
    let fallback: Vec<String> = fonts.families[&FontFamily::Proportional].clone();
    for (fam, primary) in [("medium", "Inter-Medium"), ("semibold", "Inter-SemiBold")] {
        let mut stack = vec![primary.to_owned()];
        stack.extend(fallback.iter().cloned());
        fonts.families.insert(FontFamily::Name(fam.into()), stack);
    }
    fonts
}

/// The interface type ramp: the size a widget asks for, moved onto one of a few steps.
///
/// Widgets name the size they were first drawn at (11, 11.5, 12.5, 13.5…). Read side by side,
/// a dozen sizes a half point apart look like mistakes rather than hierarchy, and 13 px Inter is
/// small at 100 % scaling. Every request goes through here so the whole interface sits on
/// caption 12, secondary 13, body 14, subtitle 16, title 18 and heading 20, with badges below
/// 10 points kept nearly as they are, since they fill fixed chips.
pub fn ui_size(size: f32) -> f32 {
    scaled(ramp(size), text_scale())
}

/// Preferences ▸ Appearance ▸ Interface text size, in percent: what it offers.
pub const TEXT_SIZES: [u16; 5] = [90, 100, 110, 120, 130];

/// The interface text size in effect, as `f32` bits (1.0 until [`set_text_scale`]). One for the
/// whole app, as the fonts are: every widget reads it through [`ui_size`].
static TEXT_SCALE: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// The interface text size in effect, as a factor.
pub fn text_scale() -> f32 {
    f32::from_bits(TEXT_SCALE.load(Ordering::Relaxed))
}

/// Make `percent` (one of [`TEXT_SIZES`]; anything else is 100) the interface text size. Returns
/// whether it changed, so the caller can lay the styles out again ([`apply`]).
pub fn set_text_scale(percent: u16) -> bool {
    let factor = if TEXT_SIZES.contains(&percent) { f32::from(percent) / 100.0 } else { 1.0 };
    TEXT_SCALE.swap(factor.to_bits(), Ordering::Relaxed) != factor.to_bits()
}

/// A ramp step at the interface text size `scale`, on whole half points so text stays on the
/// pixel grid at 100 % and 200 % displays.
fn scaled(size: f32, scale: f32) -> f32 {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    (size * scale * 2.0).round() / 2.0
}

/// The step of the ramp a size asked for sits on ([`ui_size`]).
fn ramp(size: f32) -> f32 {
    match size {
        s if !s.is_finite() || s <= 0.0 => 14.0,
        s if s < 10.0 => s + 0.5,
        s if s < 12.0 => 12.0,
        s if s < 13.0 => 13.0,
        s if s < 14.0 => 14.0,
        s if s < 16.0 => 16.0,
        s if s < 18.0 => 18.0,
        s if s <= 20.0 => 20.0,
        s => s + 2.0,
    }
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(ui_size(size))
}
pub fn medium(size: f32) -> FontId {
    FontId::new(ui_size(size), FontFamily::Name("medium".into()))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(ui_size(size), FontFamily::Name("semibold".into()))
}

/// Install the palette, widget styling, text sizes and right-to-left flag for the chosen theme.
pub fn apply(ctx: &egui::Context, kind: ThemeKind) {
    apply_tokens(ctx, Tokens::for_kind(kind));
}

/// [`apply`] with given tokens: a built-in theme, or a theme file over one
/// (`PiDFApp::effective_tokens`).
pub fn apply_tokens(ctx: &egui::Context, t: Tokens) {
    // Keep the native window inherited. A concrete egui theme pins macOS's
    // NSWindow appearance and prevents winit from delivering ThemeChanged.
    // Our saved choice owns the palette; both egui branches receive it below.
    ctx.set_theme(egui::ThemePreference::System);
    let rtl = crate::i18n::current().rtl();
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("pidf-theme"), t));
    let mut v = if t.dark() { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = t.panel;
    v.window_fill = t.card;
    v.window_stroke = Stroke::new(1.0, t.border);
    v.extreme_bg_color = t.field;
    v.faint_bg_color = t.hover;
    v.selection.bg_fill = t.accent_soft;
    v.selection.stroke = Stroke::new(1.0, t.accent);
    v.hyperlink_color = t.accent_text;
    v.override_text_color = Some(t.text);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if t.dark() { 110 } else { 38 }) };
    v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if t.dark() { 90 } else { 30 }) };
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(t.radius);
        w.fg_stroke.color = t.text;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.divider);
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_fill = t.field;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.weak_bg_fill = t.hover;
    v.widgets.hovered.bg_fill = t.hover;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.active.weak_bg_fill = t.pressed;
    v.widgets.active.bg_fill = t.pressed;
    // Stock buttons (menus, dialogs) use the same pointing hand as the custom chrome.
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.widgets.open.weak_bg_fill = t.hover;
    // Crisper text at 100–150 % scaling (#76): glyphs sit on whole pixels instead of being
    // rendered at quarter-pixel offsets, which egui notes blurs them.
    v.text_options.subpixel_binning = false;
    v.text_options.color_transfer_function = text_coverage_curve(t.dark());
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        // RTL languages mirror stock chrome (menus, combo boxes, scroll bars, headers).
        // Labels still get their paragraph direction explicitly from `bidi::ui_direction`.
        s.right_to_left = rtl;
        // Room to breathe across a row: wider gaps and button sides than egui's compact defaults.
        // Rows keep their height, so dense dialogs (Print, Preferences) still fit a small window.
        s.spacing.item_spacing = egui::vec2(10.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
        s.spacing.scroll.floating_width = 3.0;
        s.spacing.scroll.foreground_color = true;
        s.text_styles.insert(egui::TextStyle::Body, regular(13.0));
        s.text_styles.insert(egui::TextStyle::Button, regular(13.0));
        s.text_styles.insert(egui::TextStyle::Small, regular(11.0));
        s.text_styles.insert(egui::TextStyle::Heading, semibold(17.0));
        s.interaction.tooltip_delay = 0.35;
    });
    let style = ctx.global_style();
    ctx.set_style_of(egui::Theme::Light, style.clone());
    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.data_mut(|d| d.insert_temp(direction_key(), rtl));
}

/// How glyph coverage becomes opacity in the interface text: how heavy the text looks. Both
/// curves keep the interface's text as heavy as a browser draws the same face, size and colours
/// (measured with Inter at 11–17 px, 1× and 1.25×, against Firefox, which Zotero uses, and Chrome):
/// - light theme: coverage as it is, as both browsers draw dark text on white (within 5 %). The
///   `Gamma(0.75)` used before made it about 11 % heavier.
/// - dark theme: a slight boost, as browsers thicken light text on dark (Firefox not at all,
///   Chrome by about 10 %); `Gamma(0.9)` adds about 4 %. egui's dark default, `2c − c²`, added 25 %.
pub(crate) fn text_coverage_curve(dark: bool) -> egui::epaint::FontColorTransferFunction {
    if dark { egui::epaint::FontColorTransferFunction::Gamma(0.9) } else { egui::epaint::FontColorTransferFunction::Off }
}

/// Return the stable egui id holding the current right-to-left style flag.
fn direction_key() -> egui::Id {
    egui::Id::unique("pidf-style-right-to-left")
}

/// Keep stock egui chrome's direction in step with the drawing language, after a language
/// change as well as at startup. Setting a flag on both concrete themes is cheap; this avoids
/// rebuilding the whole visuals and font state every frame.
pub fn sync_direction(ctx: &egui::Context) {
    let rtl = crate::i18n::current().rtl();
    let changed = ctx.data_mut(|d| {
        if d.get_temp::<bool>(direction_key()) == Some(rtl) {
            false
        } else {
            d.insert_temp(direction_key(), rtl);
            true
        }
    });
    if changed {
        ctx.all_styles_mut(|s| s.right_to_left = rtl);
    }
}

/// WCAG 2 contrast ratio between two opaque colours (`pidf_ui_common::color::contrast`,
/// the same arithmetic theme files are checked with).
pub fn contrast(a: Color32, b: Color32) -> f32 {
    pidf_ui_common::color::contrast(Rgba::rgb(a.r(), a.g(), a.b()), Rgba::rgb(b.r(), b.g(), b.b()))
}

/// `color` as text on `background`: itself when it reads (a WCAG 2 contrast of at least 3:1, the
/// level for large or bold text), otherwise moved towards `text` until it does. A document's own
/// colours (a bookmark's `/C`) were chosen for a white panel, and dark blue on a dark theme would
/// be lost.
pub fn readable(color: Color32, background: Color32, text: Color32) -> Color32 {
    (0..=4).map(|step| color.lerp_to_gamma(text, step as f32 / 4.0)).find(|c| contrast(*c, background) >= 3.0).unwrap_or(text)
}

#[cfg(test)]
mod tests;
