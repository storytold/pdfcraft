//! The Recent colours row the pickers share survives a restart (#6577).

use crate::PdfCraftApp;
use crate::comments::colours::{RecentColours, to_rgb};
use crate::settings::{self, PdfCraftSettings};
use pdfcraft_engine::Rgb;

fn restart(app: &PdfCraftApp) -> PdfCraftApp {
    let saved = toml::to_string(&app.settings_snapshot()).unwrap();
    let mut next = PdfCraftApp::for_unit_tests();
    next.apply_settings(&toml::from_str(&saved).unwrap());
    next
}

/// Read what the palette displays, including its conversion to single precision.
fn row(app: &PdfCraftApp) -> Vec<Rgb> {
    app.recent_colours.as_srgba().into_iter().map(to_rgb).collect()
}

fn near(a: Rgb, b: Rgb) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
}

#[test]
fn recent_colours_survive_a_restart() {
    let app = PdfCraftApp::for_unit_tests();
    let (pink, blue) = ([0.96, 0.42, 0.71], [0.25, 0.55, 0.95]);
    app.recent_colours.remember(pink);
    app.recent_colours.remember(blue);
    let again = restart(&app);
    let recent = row(&again);
    assert_eq!(recent.len(), 2, "both colours come back");
    assert!(near(recent[0], blue) && near(recent[1], pink), "newest first: {recent:?}");
    assert_eq!(row(&restart(&again)), recent);
}

#[test]
fn colours_picked_after_a_restart_are_kept_and_saved() {
    let (pink, blue, green) = ([0.96, 0.42, 0.71], [0.25, 0.55, 0.95], [0.3, 0.8, 0.4]);
    let app = PdfCraftApp::for_unit_tests();
    app.recent_colours.remember(pink);
    app.recent_colours.remember(blue);
    let saved = app.settings_snapshot();
    // Run real frames here to catch a deferred restore overwriting later picks.
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::for_unit_tests();
        app.apply_settings(&saved);
        app
    });
    h.run_steps(3);
    // A dialog shares the app's list. Later frames must keep its picks.
    let dialog = h.state().recent_colours.clone();
    dialog.remember(green);
    h.run_steps(3);
    let recent = row(h.state());
    assert!(recent.len() == 3 && near(recent[0], green) && near(recent[1], blue) && near(recent[2], pink), "{recent:?}");
    dialog.remember(pink);
    h.run_steps(3);
    let recent = row(h.state());
    assert!(recent.len() == 3 && near(recent[0], pink) && near(recent[1], green) && near(recent[2], blue), "{recent:?}");
    assert_eq!(row(&restart(h.state())), recent);
}

#[test]
fn a_colour_that_clamps_to_a_swatch_is_not_a_recent_colour() {
    let recent = RecentColours::default();
    recent.remember([-1.0, 0.0, 0.0]);
    recent.remember([0.89, 0.13, 0.13]);
    assert!(recent.as_srgba().is_empty());
}

fn restored(value: serde_json::Value) -> Vec<Rgb> {
    let mut app = PdfCraftApp::for_unit_tests();
    let mut settings = PdfCraftSettings::default();
    settings.comment.recent_colours = Some(value.to_string());
    app.apply_settings(&settings);
    row(&app)
}

#[test]
fn saved_recent_colours_are_untrusted() {
    use serde_json::json;
    let mut list = vec![json!("pink"), json!([0.5, 0.5]), json!(7), json!([1.7, -0.5, 0.25]), json!([0.1, 0.2, 0.3]), json!([0.1, 0.2, 0.3])];
    for i in 0..1000 {
        list.push(json!([0.4, 0.6, f64::from(i % 10) / 10.0]));
    }
    let recent = restored(json!(list));
    assert_eq!(recent.len(), 5, "capped: {recent:?}");
    assert!(near(recent[0], [1.0, 0.0, 0.25]), "clamped, newest first: {recent:?}");
    assert!(near(recent[1], [0.1, 0.2, 0.3]));
    assert_eq!(recent.iter().filter(|c| near(**c, [0.1, 0.2, 0.3])).count(), 1);
    assert!(recent.iter().flatten().all(|v| (0.0..=1.0).contains(v)));

    let recent = restored(json!([[0.0, 0.0, 0.0], [0.2, 0.4, 0.6], [0.89, 0.13, 0.13]]));
    assert!(recent.len() == 1 && near(recent[0], [0.2, 0.4, 0.6]), "no swatches: {recent:?}");

    let mut list = vec![json!("x"); 64];
    list.push(json!([0.2, 0.4, 0.6]));
    assert!(restored(json!(list)).is_empty(), "only the first 64 entries are considered");
    for odd in [json!("red"), json!({"0": [1, 0, 0]}), json!(null)] {
        assert!(restored(odd).is_empty());
    }
}

#[test]
fn recent_colours_read_back_are_saved_before_the_first_frame() {
    let mut app = PdfCraftApp::for_unit_tests();
    let (legacy, _) = settings::import_json(r#"{"recent_colours": [[0.2, 0.4, 0.6], [1.5, 0.0, 0.0]]}"#);
    app.apply_settings(&legacy);
    let saved = app.settings_snapshot().comment.recent_colours.unwrap();
    assert_eq!(serde_json::from_str::<Vec<Rgb>>(&saved).unwrap(), [[0.2, 0.4, 0.6], [1.0, 0.0, 0.0]]);
}
