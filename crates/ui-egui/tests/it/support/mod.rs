//! State-based waits for native preparation, which completes between UI frames, and pointer
//! input in the frames the platform delivers it in ([`input`]), and the skip for tests whose text
//! the interface fonts cannot draw ([`skip_without_glyphs`]).
use std::collections::BTreeSet;

use egui::FontId;
use egui::epaint::text::{Fonts, TextOptions};
use egui_kittest::Harness;
use pidf_ui_egui::{PiDFApp, i18n, theme};

pub mod fixtures;
pub mod input;
pub mod view;

/// Step frames until `ready` holds or 30 seconds pass, and say whether it held. For background work
/// (a worker-thread open, page text arriving) that a test then asserts on itself: a frame count is
/// not a time, and a busy runner may not have finished the work within one. Sleeps briefly between
/// frames so the worker threads get the CPU.
#[must_use]
pub fn step_until(h: &mut Harness<'static, PiDFApp>, mut ready: impl FnMut(&mut Harness<'static, PiDFApp>) -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        h.step();
        if ready(h) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Step frames until nothing is waiting to be rendered, and fail the test if that takes over 30
/// seconds: what a test checks next is on the rendered page.
pub fn settle(h: &mut Harness<'static, PiDFApp>) {
    let settled = step_until(h, |h| {
        h.run_steps(1);
        !h.state().render_pending()
    });
    assert!(settled, "pages rendered");
}

pub fn wait_until(h: &mut Harness<'static, PiDFApp>, what: &str, ready: impl Fn(&PiDFApp) -> bool) {
    let held = step_until(h, |h| ready(h.state()));
    assert!(
        held,
        "timed out waiting for {what}: views={}, active={:?}, password={:?}, toast={:?}",
        h.state().views.len(),
        h.state().active,
        h.state().password_prompt.as_ref().map(|p| (&p.name, &p.error)),
        h.state().toast
    );
}

/// Open the in-window menu bar's `title` menu (File, Edit, View…).
pub fn open_menu(h: &mut Harness<'static, PiDFApp>, title: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by(|n| n.role() == egui::accesskit::Role::MenuItem && n.label().as_deref() == Some(title)).click();
    h.run_steps(2);
}

/// Whether the last frame asked the platform for the clipboard (`RequestPaste`, Edit ▸ Paste's).
pub fn asked_for_the_clipboard(h: &Harness<'static, PiDFApp>) -> bool {
    h.output().viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::RequestPaste))
}

/// The menu row labelled `label` in an open menu: a plain item, a submenu, or a check or radio
/// item (Edit ▸ Edit a PDF is ticked while its workspace is on).
pub fn menu_row<'h>(h: &'h Harness<'static, PiDFApp>, label: &str) -> egui_kittest::Node<'h> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let label = label.to_owned();
    h.get_by(move |n| {
        matches!(n.role(), Role::MenuItem | Role::MenuItemCheckBox | Role::MenuItemRadio) && n.label().as_deref() == Some(label.as_str())
    })
}

/// #2755: page content scrolled up under the top bar must leave the bar its own cursor. Scrolls
/// the first page until `what` (a rect on screen now) lies across the bar's middle, and returns,
/// for points across the bar at its left, middle and right, the cursor there with nothing under
/// the bar and the cursor with `what` under it. The rect is followed by the scroll, not looked up
/// again: content may hide itself once it is under the bar.
pub fn top_bar_cursors(h: &mut Harness<'static, PiDFApp>, what: egui::Rect) -> Vec<(egui::CursorIcon, egui::CursorIcon)> {
    use egui_kittest::kittest::Queryable;
    let page = |h: &Harness<'static, PiDFApp>| h.state().views[0].page_screen_rect(0).expect("on screen");
    let bar = h.get_by_label("Find tools and commands").rect().center().y;
    let start = page(h);
    let y = what.center().y - start.top();
    // Where the page starts with nothing scrolled: nothing is under the bar.
    h.state_mut().views[0].goto = Some((0, 0.0));
    h.run_steps(4);
    let top = page(h).top();
    let points = [what.left() + 6.0, what.center().x, what.right() - 6.0].map(|x| egui::pos2(x, bar));
    let cursor_at = |h: &mut Harness<'static, PiDFApp>, at: egui::Pos2| {
        h.hover_at(at);
        h.run_steps(2);
        h.output().platform_output.cursor_icon
    };
    let alone: Vec<_> = points.iter().map(|&at| cursor_at(h, at)).collect();
    h.state_mut().views[0].goto = Some((0, (top - (bar - y)) / page(h).height()));
    h.run_steps(4);
    let under = what.translate(egui::vec2(0.0, page(h).top() - start.top()));
    points
        .iter()
        .zip(alone)
        .map(|(&at, alone)| {
            assert!(under.contains(at), "{under:?} lies under the top bar at {at:?}");
            (alone, cursor_at(h, at))
        })
        .collect()
}

/// Show the Preferences tab `label` (General & Interface, Appearance, Documents and view, …).
pub fn preferences_tab(h: &mut Harness<'static, PiDFApp>, label: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by_role_and_label(egui::accesskit::Role::Tab, label).click();
    // The dialog may grow to fit the tab's settings over the next frames.
    h.run_steps(8);
}

/// Show the Preferences tab at `index` (0 is General & Interface), in any interface language.
pub fn preferences_tab_at(h: &mut Harness<'static, PiDFApp>, index: usize) {
    use egui_kittest::kittest::Queryable;
    h.query_all_by_role(egui::accesskit::Role::Tab).nth(index).expect("a Preferences tab").click();
    h.run_steps(8);
}

/// Pick `value` in the drop-down list named `list` (a Preferences setting, say), with clicks.
pub fn choose(h: &mut Harness<'static, PiDFApp>, list: &str, value: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, list).scroll_to_me();
    // Preferences scrolls with an animation: let it end before clicking.
    h.run_steps(20);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, list).click();
    h.run_steps(3);
    h.get_by(|n| n.label().as_deref() == Some(value) && n.role() != egui::accesskit::Role::ComboBox && n.role() != egui::accesskit::Role::Tab)
        .click();
    h.run_steps(3);
}

/// Run the menu item `id` as a click on it in either menu bar does, then let the app catch up.
/// The workspaces open this way: Edit ▸ Edit a PDF (`edit.workspace`), Edit ▸ Convert ▸ Export a
/// PDF (`edit.convert.workspace`) and Sign ▸ Fill & Sign ▸ Fill & Sign (`sign.workspace`).
pub fn run_menu(h: &mut Harness<'static, PiDFApp>, id: &str) {
    let ctx = h.ctx.clone();
    h.state_mut().run_menu_command(&ctx, &craft_menu::CommandRef::new(id));
    h.run_steps(3);
}

/// The widget labelled `label` outside the menu bar, whose titles (File, Edit, Sign…) may share it.
pub fn outside_menus<'h>(h: &'h Harness<'static, PiDFApp>, label: &str) -> egui_kittest::Node<'h> {
    use egui_kittest::kittest::Queryable;
    let label = label.to_owned();
    h.get_by(move |n| n.role() != egui::accesskit::Role::MenuItem && n.label().as_deref() == Some(label.as_str()))
}

/// Whether the test `name` must skip because the interface fonts lack a glyph for a character it
/// draws: one in `text` or in the catalog of the interface `language`. egui 0.37 test harnesses
/// panic on a missing glyph, and Japanese, Chinese and Thai faces come only from the optional
/// craft-fonts build input or a face installed on this machine. Prints the skip line.
///
/// The fonts are those the app installs for `language` and for the default CJK preference: a
/// switch to Chinese installs its fonts for the next frame, so the first frame in Chinese draws
/// with the fonts of the language before it.
///
/// A build that requires craft-fonts (`CRAFT_FONTS_REQUIRED=1`, as the CI gate sets) never skips:
/// a missing glyph there is a failure.
pub fn skip_without_glyphs(name: &str, language: &str, text: &str) -> bool {
    if std::env::var("CRAFT_FONTS_REQUIRED").as_deref() == Ok("1") {
        return false;
    }
    let catalogs: Vec<&str> = i18n::Lang::from_code(language).into_iter().flat_map(i18n::Lang::catalog_texts).collect();
    let translations = catalogs.iter().flat_map(|c| c.lines()).filter(|l| !l.starts_with('#')).filter_map(|l| l.split('\t').nth(2));
    let chars: BTreeSet<char> = std::iter::once(text).chain(translations).flat_map(str::chars).filter(|c| !c.is_control()).collect();
    let cjk = theme::CjkPreference::for_language(language);
    let missing = [theme::CjkPreference::Default, cjk].into_iter().find_map(|cjk| {
        let defs = theme::installed_font_definitions(cjk);
        let families: Vec<FontId> = defs.families.keys().map(|f| FontId::new(13.0, f.clone())).collect();
        let mut fonts = Fonts::new(TextOptions::default(), defs);
        chars.iter().copied().find(|c| families.iter().any(|id| !fonts.has_glyphs(id, &c.to_string())))
    });
    let Some(missing) = missing else {
        return false;
    };
    eprintln!("skipping {name}: no interface font draws {missing:?} (set CRAFT_FONTS_DIR to a craft-fonts checkout with a face for it)");
    true
}

/// Whether `name` is skipped because the build embeds no craft-i18n catalogs (English only).
pub fn skip_without_catalogs(name: &str) -> bool {
    let skip = !pidf_ui_egui::i18n::catalogs_embedded();
    if skip {
        eprintln!("skipping {name}: built without craft-i18n (set CRAFT_I18N_DIR to a craft-i18n checkout)");
    }
    skip
}

/// Open Help ▸ Keyboard shortcuts with a click, as a user would, so whatever had the keyboard loses
/// it as it does then.
pub fn open_shortcuts_from_the_help_menu(h: &mut Harness<'static, PiDFApp>) {
    use egui_kittest::kittest::Queryable;
    open_menu(h, "Help");
    h.get_by(|n| n.role() == egui::accesskit::Role::MenuItem && n.label().is_some_and(|l| l.starts_with("Keyboard shortcuts"))).click();
    h.run_steps(4);
    assert!(h.state().dialog.is_some(), "Keyboard shortcuts is open");
}
