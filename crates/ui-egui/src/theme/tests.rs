use super::*;

/// Arabic and Kurdish switch stock chrome to mirror from the right; English switches it
/// back. This is the `Style::right_to_left` half of the explicit RTL policy.
#[test]
fn arabic_chrome_is_right_to_left_after_the_language_changes() {
    if !crate::i18n::needs_catalogs() {
        return;
    }
    let previous = crate::i18n::current();
    let ctx = egui::Context::default();
    crate::i18n::set_current(crate::i18n::Lang::from_code("ar").expect("registered language"));
    apply(&ctx, ThemeKind::Light);
    assert!(ctx.global_style().right_to_left);
    crate::i18n::set_current(crate::i18n::Lang::EN);
    sync_direction(&ctx);
    assert!(!ctx.global_style().right_to_left);
    crate::i18n::set_current(previous);
}

/// The ink a coverage curve puts down relative to coverage as it is, over evenly spread coverage.
fn ink_gain(curve: egui::epaint::FontColorTransferFunction) -> f32 {
    let samples = (1..100).map(|i| i as f32 / 100.0);
    samples.clone().map(|c| curve.alpha_from_coverage(c)).sum::<f32>() / samples.sum::<f32>()
}

/// Interface text is no heavier than a browser draws the same face (Zotero's Firefox and Chrome,
/// measured with Inter at 1× and 1.25×): dark text on light keeps its coverage, and light text on
/// dark is boosted no more than Chrome boosts it (about a gamma of 0.8, a gain of 1.11 here). The
/// curves before (a gamma of 0.75 in light themes, egui's `2c − c²` in dark ones) gained 1.14
/// and 1.33: on real text at 1×, 11–14 % more ink than the browsers in light themes and 14–29 %
/// more in dark ones.
#[test]
fn interface_text_is_as_heavy_as_a_browser_draws_it() {
    for (kind, most) in [(ThemeKind::Light, 1.001), (ThemeKind::Dark, 1.11)] {
        let ctx = egui::Context::default();
        apply(&ctx, kind);
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let curve = ctx.style_of(theme).visuals.text_options.color_transfer_function;
            let gain = ink_gain(curve);
            assert!((0.999..=most).contains(&gain), "{kind:?} theme, egui {theme:?} style: {curve:?} gains {gain}");
        }
    }
}

/// #3193: a bookmark's own colour is kept where it reads on the panel, and moved towards the
/// theme's text colour where it doesn't (dark blue on the dark panel), never past it.
#[test]
fn a_document_colour_is_kept_where_it_reads() {
    let (light, dark) = (Tokens::for_kind(ThemeKind::Light), Tokens::for_kind(ThemeKind::Dark));
    let red = Color32::from_rgb(255, 0, 0);
    assert_eq!(readable(red, light.panel, light.text), red, "red reads on white");
    let navy = Color32::from_rgb(0, 0, 128);
    assert_eq!(readable(navy, light.panel, light.text), navy);
    let lifted = readable(navy, dark.panel, dark.text);
    assert_ne!(lifted, navy, "navy is lost on the dark panel");
    assert!(contrast(lifted, dark.panel) >= 3.0, "{lifted:?}");
    assert_ne!(lifted, dark.text, "only as far as it needs");
    // Even the panel's own colour comes out readable.
    assert!(contrast(readable(dark.panel, dark.panel, dark.text), dark.panel) >= 3.0);
    assert!(contrast(readable(light.panel, light.panel, light.text), light.panel) >= 3.0);
}
use egui::epaint::text::{Fonts, TextOptions};

const HINTING_CORPUS: [&str; 4] = ["Il1MWmw", "Hamburgefonts", "0123456789 .,;:!?()[]{}+-=/\\", "Café Ångström déjà-vu Ωμέγα Ελληνικά Журнал"];
const HINTING_SIZES: [f32; 6] = [10.0, 11.0, 12.0, 13.0, 14.0, 16.0];
const HINTING_PPPS: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

fn primary_families() -> [(FontFamily, &'static str); 4] {
    [
        (FontFamily::Proportional, "Inter"),
        (FontFamily::Name("medium".into()), "Inter-Medium"),
        (FontFamily::Name("semibold".into()), "Inter-SemiBold"),
        (FontFamily::Monospace, "JetBrainsMono"),
    ]
}

fn raster_edge_and_ink(fonts: &mut Fonts, id: FontId, text: &str, ppp: f32) -> (u64, u64) {
    let galley = {
        let mut view = fonts.with_pixels_per_point(ppp);
        view.layout_no_wrap(text.to_owned(), id, Color32::BLACK).as_ref().clone()
    };
    let image = fonts.image();
    let mut edge = 0u64;
    let mut ink = 0u64;
    for glyph in galley.rows.iter().flat_map(|row| &row.glyphs) {
        let [x0, y0] = glyph.uv_rect.min.map(usize::from);
        let [x1, y1] = glyph.uv_rect.max.map(usize::from);
        for y in y0..y1 {
            for x in x0..x1 {
                let alpha = image.pixels[y * image.size[0] + x].a();
                ink += u64::from(alpha);
                if x > x0 {
                    let left = image.pixels[y * image.size[0] + x - 1].a();
                    edge += u64::from(alpha.abs_diff(left));
                }
            }
        }
    }
    (edge, ink)
}

fn mono_raster_measure(fonts: &mut Fonts, ppp: f32) -> (u64, u64) {
    let mut edge = 0;
    let mut ink = 0;
    for size in HINTING_SIZES {
        for text in HINTING_CORPUS {
            let (glyph_edge, glyph_ink) = raster_edge_and_ink(fonts, FontId::monospace(size), text, ppp);
            edge += glyph_edge;
            ink += glyph_ink;
        }
    }
    (edge, ink)
}

fn layout_signature(galley: &egui::Galley) -> Vec<u32> {
    let mut signature = vec![
        galley.rect.min.x.to_bits(),
        galley.rect.min.y.to_bits(),
        galley.rect.max.x.to_bits(),
        galley.rect.max.y.to_bits(),
        u32::from(galley.elided),
        galley.rows.len() as u32,
    ];
    for row in &galley.rows {
        signature.extend([
            u32::from(row.ends_with_newline),
            row.pos.x.to_bits(),
            row.pos.y.to_bits(),
            row.size.x.to_bits(),
            row.size.y.to_bits(),
            row.glyphs.len() as u32,
        ]);
        for glyph in &row.glyphs {
            signature.extend([
                glyph.chr as u32,
                glyph.pos.x.to_bits(),
                glyph.pos.y.to_bits(),
                glyph.advance_width.to_bits(),
                glyph.line_height.to_bits(),
                glyph.font_ascent.to_bits(),
                glyph.font_height.to_bits(),
                glyph.font_face_ascent.to_bits(),
                glyph.font_face_height.to_bits(),
            ]);
        }
    }
    signature
}

fn galley(fonts: &mut Fonts, family: FontFamily, size: f32, ppp: f32, text: &str) -> egui::Galley {
    let mut view = fonts.with_pixels_per_point(ppp);
    view.layout_no_wrap(text.to_owned(), FontId::new(size, family), Color32::BLACK).as_ref().clone()
}

fn hinting_test_fonts(platform: FontPolicyPlatform) -> Fonts {
    Fonts::new(
        TextOptions {
            subpixel_binning: false,
            color_transfer_function: egui::epaint::FontColorTransferFunction::Gamma(0.75),
            ..TextOptions::default()
        },
        font_definitions_for_platform(false, platform),
    )
}

/// The y position of each glyph of `text` laid out by egui at `size` points, in points from
/// the top of the row.
fn baselines(fallback: FontData, size: f32, text: &str) -> Vec<f32> {
    let mut defs = FontDefinitions::empty();
    defs.font_data.insert("Inter".into(), Arc::new(FontData::from_static(pidf_fonts::INTER_REGULAR)));
    defs.font_data.insert("fallback".into(), Arc::new(fallback));
    defs.families.insert(FontFamily::Proportional, vec!["Inter".into(), "fallback".into()]);
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    let g = galley(&mut fonts, FontFamily::Proportional, size, 1.0, text);
    g.rows[0].glyphs.iter().map(|gl| gl.pos.y).collect()
}

#[test]
fn fallback_faces_share_the_interface_baseline() {
    // Dancing Script's metrics differ from Inter's the way a Chinese face's do (by 0.044 em),
    // and it has letters Inter doesn't (Ǆ), which egui then takes from it.
    let dancing: &'static [u8] = include_bytes!("../../../../assets/fonts/DancingScript.ttf");
    let size = 100.0;
    // As egui lays it out by itself, Ǆ sits ~4 pt off H's baseline: the bug (#1676).
    let raw = baselines(FontData::from_static(dancing), size, "HǄ");
    assert!((raw[1] - raw[0]).abs() > 3.0, "the test fonts must differ: {raw:?}");
    // `FallbackAlign::Baseline` puts every face on the same baseline, to the pixel.
    let aligned = baselines(on_interface_baseline(FontData::from_static(dancing)), size, "HǄ");
    assert!((aligned[1] - aligned[0]).abs() <= 1.0, "{aligned:?}");
    assert_eq!(on_interface_baseline(FontData::from_static(dancing)).tweak.fallback_align, FallbackAlign::Baseline);
}

/// The policy only exists on native platforms (`installed_font_definitions` has no installed
/// faces on wasm), so the test must not use it in a wasm test build.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn traditional_chinese_keeps_an_installed_face_when_hans_is_embedded() {
    use crate::system_fonts::Need;
    assert_eq!(installed_fallback_need(CjkPreference::SimplifiedChinese, true), Need::Other);
    assert_eq!(installed_fallback_need(CjkPreference::SimplifiedChinese, false), Need::Hans);
    assert_eq!(installed_fallback_need(CjkPreference::TraditionalChinese, true), Need::Hant);
    assert_eq!(installed_fallback_need(CjkPreference::TraditionalChinese, false), Need::Hant);
    assert_eq!(installed_fallback_need(CjkPreference::Default, true), Need::Other);
}

#[test]
fn windows_hinting_changes_only_the_jetbrains_symmetric_rendering_field() {
    let baseline = font_definitions_for_platform(false, FontPolicyPlatform::Other);
    let windows = font_definitions_for_platform(false, FontPolicyPlatform::Windows);

    assert_eq!(baseline.families, windows.families);
    assert_eq!(baseline.font_data.keys().collect::<Vec<_>>(), windows.font_data.keys().collect::<Vec<_>>());
    for (family, name) in primary_families() {
        let baseline_data = &baseline.font_data[name];
        let windows_data = &windows.font_data[name];
        assert_eq!(baseline_data.tweak, FontTweak::default(), "baseline {name}");
        if name == "JetBrainsMono" {
            assert_eq!(
                windows_data.tweak,
                FontTweak {
                    hinting_target: HintingTarget::Smooth(SmoothHinting { symmetric_rendering: false, ..SmoothHinting::default() }),
                    ..FontTweak::default()
                },
                "Windows {name}"
            );
        } else {
            assert_eq!(windows_data.tweak, baseline_data.tweak, "Windows {name}");
        }
        assert_eq!(primary_font_tweak(FontPolicyPlatform::Other, name), baseline_data.tweak, "non-Windows policy for {family:?}");
    }
    for (name, data) in &baseline.font_data {
        if !["Inter", "Inter-Medium", "Inter-SemiBold", "JetBrainsMono"].contains(&name.as_str()) {
            assert_eq!(windows.font_data[name].tweak, data.tweak, "Windows fallback {name}");
        }
    }
    assert_eq!(
        font_definitions_for(false).font_data["JetBrainsMono"].tweak,
        font_definitions_for_platform(false, current_font_policy_platform()).font_data["JetBrainsMono"].tweak
    );
}

#[test]
#[ignore = "measurement probe: asserts exact egui rasterisation deltas, which change with egui upgrades; run with --ignored when retuning the hinting"]
fn windows_hinting_improves_low_dpi_mono_raster_without_changing_layout_or_coverage() {
    let mut baseline = hinting_test_fonts(FontPolicyPlatform::Other);
    let mut windows = hinting_test_fonts(FontPolicyPlatform::Windows);

    for ppp in HINTING_PPPS {
        let (baseline_edge, baseline_ink) = mono_raster_measure(&mut baseline, ppp);
        let (windows_edge, windows_ink) = mono_raster_measure(&mut windows, ppp);
        // Compare horizontal alpha-edge energy per ink alpha; this is a deterministic
        // vertical-stem sharpness proxy, not an absolute typography quality score.
        let baseline_sharpness = baseline_edge as f64 / baseline_ink as f64;
        let windows_sharpness = windows_edge as f64 / windows_ink as f64;
        let sharpness_change = windows_sharpness / baseline_sharpness - 1.0;
        let weight_change = windows_ink as f64 / baseline_ink as f64 - 1.0;
        if ppp < 2.0 {
            assert!(sharpness_change > 0.002, "{ppp} ppp sharpness change: {sharpness_change:.2}%", sharpness_change = sharpness_change * 100.0);
        } else {
            assert!(sharpness_change >= -0.01, "{ppp} ppp sharpness change: {sharpness_change:.2}%", sharpness_change = sharpness_change * 100.0);
        }
        assert!(weight_change.abs() < 0.05, "{ppp} ppp ink change: {weight_change:.2}%", weight_change = weight_change * 100.0);
    }

    for ppp in HINTING_PPPS {
        for size in HINTING_SIZES {
            for (family, _) in primary_families() {
                for text in HINTING_CORPUS {
                    assert_eq!(
                        baseline.has_glyphs(&FontId::new(size, family.clone()), text),
                        windows.has_glyphs(&FontId::new(size, family.clone()), text),
                        "{family:?} {text:?}"
                    );
                    assert_eq!(
                        layout_signature(&galley(&mut baseline, family.clone(), size, ppp, text)),
                        layout_signature(&galley(&mut windows, family.clone(), size, ppp, text)),
                        "{family:?}, {size} pt, {ppp} ppp, {text:?}"
                    );
                }
            }
        }
    }
}

/// Every interface family draws U+FFFD. The app shows it on purpose, for text that isn't UTF-8
/// (a custom property name in Document Properties); without a face for it, egui draws an empty
/// box and its test harness panics.
#[test]
fn every_interface_family_draws_the_replacement_character() {
    let mut fonts = hinting_test_fonts(FontPolicyPlatform::Other);
    for (family, _) in primary_families() {
        assert!(fonts.has_glyphs(&FontId::new(13.0, family.clone()), "Dept\u{FFFD}"), "{family:?}");
    }
}

/// "Use system setting" draws what the operating system says, dark or light.
#[test]
fn following_the_system_draws_what_the_system_says() {
    assert_eq!(ThemePreference::System.resolve(Some(true), ThemeKind::Light), ThemeKind::Dark);
    assert_eq!(ThemePreference::System.resolve(Some(false), ThemeKind::Dark), ThemeKind::Light);
}

/// An operating system that says nothing leaves the last choice standing, and an explicit
/// Light or Dark is never overridden by what the system says.
#[test]
fn an_answerless_system_leaves_the_choice_and_an_explicit_one_stands() {
    assert_eq!(ThemePreference::System.resolve(None, ThemeKind::Light), ThemeKind::Light);
    assert_eq!(ThemePreference::System.resolve(None, ThemeKind::Dark), ThemeKind::Dark);
    assert_eq!(ThemePreference::Light.resolve(Some(true), ThemeKind::Dark), ThemeKind::Light);
    assert_eq!(ThemePreference::Dark.resolve(Some(false), ThemeKind::Light), ThemeKind::Dark);
}

#[test]
fn press_darkens_then_sinks() {
    let rest = Color32::from_rgb(0xFF, 0xFF, 0xFF);
    let hover = Color32::from_rgb(0xF0, 0xF0, 0xF3);
    let pressed = Color32::from_rgb(0xE4, 0xE4, 0xE9);
    let idle = Press { hover: 0.0, down: 0.0 };
    assert_eq!(idle.fill(rest, hover, pressed), rest);
    assert_eq!(idle.offset(), Vec2::ZERO);
    let held = Press { hover: 1.0, down: 1.0 };
    assert_eq!(held.fill(rest, hover, pressed), pressed);
    assert_eq!(held.offset(), Vec2::new(0.0, 1.0));
}

#[test]
fn text_is_readable_on_every_surface() {
    // #76: the faintest text (hints, zoom level, captions) was 3.3:1 in the light theme.
    for kind in [ThemeKind::Light, ThemeKind::Dark] {
        let t = Tokens::for_kind(kind);
        for (name, fg) in [("text", t.text), ("text_muted", t.text_muted), ("text_faint", t.text_faint)] {
            for bg in [t.chrome, t.panel, t.card, t.pasteboard] {
                let r = contrast(fg, bg);
                assert!(r >= 4.5, "{kind:?} {name} on {bg:?}: {r:.2}:1, WCAG AA needs 4.5:1");
            }
        }
    }
}

/// Every interface size lands on one of the ramp's few steps, in the order it was asked for, so a
/// label asked for at 12.5 is never drawn larger than one asked for at 13.
#[test]
fn interface_sizes_sit_on_the_type_ramp_in_order() {
    let asked = [11.0, 11.5, 12.0, 12.5, 13.0, 13.5, 14.0, 15.5, 16.0, 17.0, 18.0, 20.0, 22.0];
    let steps = [12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 24.0];
    for size in asked {
        assert!(steps.contains(&ui_size(size)), "{size} → {} is off the ramp", ui_size(size));
        assert!(ui_size(size) >= size, "{size} shrank to {}", ui_size(size));
    }
    assert!(asked.windows(2).all(|w| ui_size(w[0]) <= ui_size(w[1])));
    // Chip badges keep nearly their size; nonsense falls back to body text.
    assert_eq!(ui_size(9.5), 10.0);
    assert_eq!(ui_size(f32::NAN), 14.0);
    assert_eq!(regular(13.0).size, 14.0);
    assert_eq!(semibold(17.0).size, 18.0);
}

/// The interface text size scales every step and keeps them on half points, in order.
#[test]
fn the_interface_text_size_scales_the_ramp() {
    assert_eq!(scaled(ramp(13.0), 1.0), 14.0);
    assert_eq!(scaled(ramp(13.0), 1.2), 17.0);
    assert_eq!(scaled(ramp(11.0), 0.9), 11.0);
    assert_eq!(scaled(ramp(13.0), f32::NAN), 14.0);
    for percent in TEXT_SIZES {
        let scale = f32::from(percent) / 100.0;
        let steps: Vec<f32> = [11.0, 12.5, 13.0, 15.0, 17.0, 18.0].iter().map(|s| scaled(ramp(*s), scale)).collect();
        assert!(steps.windows(2).all(|w| w[0] < w[1]), "{percent}%: {steps:?}");
        assert!(steps.iter().all(|s| (s * 2.0).fract() == 0.0), "{percent}%: {steps:?}");
    }
}

/// Interface font: a chosen face leads the proportional, medium and semibold stacks with Inter
/// right behind it for what it lacks; monospaced text keeps JetBrains Mono; Inter changes nothing.
#[test]
fn the_interface_font_leads_every_text_stack_with_inter_behind_it() {
    let offered = UiFont::offered();
    for face in [UiFont::Inter, UiFont::Ubuntu, UiFont::JetBrainsMono, UiFont::Hack] {
        assert!(offered.contains(&face), "{face:?} ships with every build");
    }
    assert_eq!(offered.contains(&UiFont::BizUdpGothic), !pidf_fonts::ui_japanese_fonts().is_empty(), "BIZ UDPGothic needs craft-fonts");
    let plain = font_definitions();
    let mut same = font_definitions();
    UiFont::Inter.apply(&mut same);
    assert_eq!(plain.families, same.families);
    for (face, first) in [(UiFont::Ubuntu, "Ubuntu-Light"), (UiFont::Hack, "Hack"), (UiFont::JetBrainsMono, "JetBrainsMono")] {
        let mut fonts = font_definitions();
        face.apply(&mut fonts);
        for family in [FontFamily::Proportional, FontFamily::Name("medium".into()), FontFamily::Name("semibold".into())] {
            let stack = &fonts.families[&family];
            assert_eq!(stack[0], first, "{face:?} {family:?}");
            assert!(stack.iter().filter(|n| *n == first).count() == 1, "{face:?} {family:?} once: {stack:?}");
        }
        assert_eq!(fonts.families[&FontFamily::Proportional][1], "Inter", "{face:?}: Inter next");
        assert_eq!(fonts.families[&FontFamily::Monospace][0], "JetBrainsMono", "{face:?}: code keeps its face");
        // Every name in every stack is a face the definitions hold.
        for stack in fonts.families.values() {
            assert!(stack.iter().all(|n| fonts.font_data.contains_key(n)), "{face:?}: {stack:?}");
        }
    }
}

/// The palettes moved to `pidf_ui_common::palette`; the tokens must be the very colours the
/// literals here gave before the move.
#[test]
fn built_in_tokens_are_the_colours_they_always_were() {
    let rgb = Color32::from_rgb;
    let light = Tokens::for_kind(ThemeKind::Light);
    let dark = Tokens::for_kind(ThemeKind::Dark);
    let expect = |t: Tokens| {
        [
            t.titlebar,
            t.chrome,
            t.panel,
            t.pasteboard,
            t.card,
            t.border,
            t.divider,
            t.text,
            t.text_muted,
            t.text_faint,
            t.icon,
            t.hover,
            t.pressed,
            t.selected,
            t.accent,
            t.accent_text,
            t.accent_soft,
            t.field,
            t.badge_new,
            t.page_shadow,
        ]
    };
    assert_eq!(
        expect(light),
        [
            rgb(0xE9, 0xE9, 0xEB),
            rgb(0xFF, 0xFF, 0xFF),
            rgb(0xFF, 0xFF, 0xFF),
            rgb(0xF1, 0xF1, 0xF3),
            rgb(0xFF, 0xFF, 0xFF),
            rgb(0xDA, 0xDA, 0xDE),
            rgb(0xE8, 0xE8, 0xEB),
            rgb(0x22, 0x22, 0x26),
            rgb(0x5E, 0x5E, 0x66),
            rgb(0x6B, 0x6B, 0x73),
            rgb(0x44, 0x44, 0x4B),
            rgb(0xF0, 0xF0, 0xF3),
            rgb(0xE4, 0xE4, 0xE9),
            rgb(0xE6, 0xEE, 0xFD),
            rgb(0x1B, 0x63, 0xE0),
            rgb(0x17, 0x55, 0xC4),
            rgb(0xE3, 0xEC, 0xFD),
            rgb(0xFF, 0xFF, 0xFF),
            rgb(0x1B, 0x63, 0xE0),
            Color32::from_black_alpha(34),
        ]
    );
    assert_eq!(
        expect(dark),
        [
            rgb(0x1B, 0x1B, 0x1E),
            rgb(0x26, 0x26, 0x2A),
            rgb(0x26, 0x26, 0x2A),
            rgb(0x19, 0x19, 0x1C),
            rgb(0x2E, 0x2E, 0x33),
            rgb(0x3C, 0x3C, 0x43),
            rgb(0x33, 0x33, 0x39),
            rgb(0xEC, 0xEC, 0xEF),
            rgb(0xAE, 0xAE, 0xB6),
            rgb(0x97, 0x97, 0x9E),
            rgb(0xD4, 0xD4, 0xDA),
            rgb(0x34, 0x34, 0x3A),
            rgb(0x3E, 0x3E, 0x45),
            rgb(0x23, 0x3A, 0x63),
            rgb(0x4B, 0x8B, 0xF5),
            rgb(0x8C, 0xB6, 0xFA),
            rgb(0x24, 0x36, 0x57),
            rgb(0x1E, 0x1E, 0x22),
            rgb(0x3D, 0x7D, 0xEE),
            Color32::from_black_alpha(120),
        ]
    );
    assert_eq!((light.radius, dark.radius), (6, 6));
    assert_eq!((light.kind, dark.kind), (ThemeKind::Light, ThemeKind::Dark));
}

/// Tokens from a theme file reach `Tokens::get` and the egui visuals.
#[test]
fn theme_file_tokens_reach_the_context() {
    let theme = pidf_ui_common::theme::parse(
        "version = 1\nname = \"Plum\"\nbase = \"dark\"\nradius = 2\n[colors]\npanel = \"#2A1F2D\"\naccent = \"#7A3E9D\"\n",
    )
    .unwrap()
    .resolve()
    .unwrap();
    let ctx = egui::Context::default();
    apply_tokens(&ctx, Tokens::from_theme(&theme));
    let t = Tokens::get(&ctx);
    assert_eq!(t.kind, ThemeKind::Dark);
    assert_eq!(t.panel, Color32::from_rgb(0x2A, 0x1F, 0x2D));
    assert_eq!(t.radius, 2);
    assert_eq!(ctx.global_style().visuals.panel_fill, t.panel);
    assert_eq!(ctx.global_style().visuals.selection.stroke.color, t.accent);
}

/// Every interface font settings have saved still loads, by the same text; an installed family is
/// saved as `installed:<name>`, and anything else (a font from nowhere, an empty or overlong name,
/// control characters) doesn't load.
#[test]
fn every_saved_interface_font_loads_and_an_installed_family_has_its_own_form() {
    let shipped = [
        ("inter", UiFont::Inter),
        ("ubuntu", UiFont::Ubuntu),
        ("biz-udp-gothic", UiFont::BizUdpGothic),
        ("jetbrains-mono", UiFont::JetBrainsMono),
        ("hack", UiFont::Hack),
    ];
    for (text, font) in shipped {
        assert_eq!(UiFont::from_saved(text), Some(font.clone()));
        assert_eq!(font.saved(), text);
        assert_eq!(serde_json::to_value(&font).unwrap(), serde_json::json!(text));
        assert_eq!(serde_json::from_value::<UiFont>(serde_json::json!(text)).unwrap(), font);
    }
    let calibri = UiFont::Installed("Calibri".into());
    assert_eq!(calibri.saved(), "installed:Calibri");
    assert_eq!(UiFont::from_saved("installed:Calibri"), Some(calibri.clone()));
    assert_eq!(serde_json::from_value::<UiFont>(serde_json::json!("installed:Calibri")).unwrap(), calibri);
    assert_eq!(calibri.label(), "Calibri");
    let long = format!("installed:{}", "x".repeat(MAX_FAMILY_NAME + 1));
    for bad in ["comic-sans", "Calibri", "installed:", "installed:   ", "installed:a\u{7}b", long.as_str(), ""] {
        assert_eq!(UiFont::from_saved(bad), None, "{bad:?}");
        assert!(serde_json::from_value::<UiFont>(serde_json::json!(bad)).is_err());
    }
    assert!(serde_json::from_value::<UiFont>(serde_json::json!(5)).is_err());
}

/// An installed family leads the stacks once its faces are in the definitions, with Inter behind
/// it; until they are (its files not read yet, or not installed here), nothing changes: Inter.
#[test]
fn an_installed_family_draws_once_its_faces_are_in() {
    let calibri = UiFont::Installed("Calibri".into());
    let plain = font_definitions();
    let mut without = font_definitions();
    calibri.apply(&mut without);
    assert_eq!(plain.families, without.families, "no faces: Inter");
    let mut fonts = font_definitions();
    let inter = egui::FontData::from_static(include_bytes!("../../../../assets/fonts/Inter-Regular.ttf"));
    for name in INSTALLED_FACES {
        fonts.font_data.insert(name.to_owned(), std::sync::Arc::new(inter.clone()));
    }
    calibri.apply(&mut fonts);
    for (family, face) in [
        (FontFamily::Proportional, "installed-regular"),
        (FontFamily::Name("medium".into()), "installed-medium"),
        (FontFamily::Name("semibold".into()), "installed-semibold"),
    ] {
        assert_eq!(fonts.families[&family][0], face);
    }
    assert_eq!(fonts.families[&FontFamily::Proportional][1], "Inter", "Inter for what it lacks");
}
