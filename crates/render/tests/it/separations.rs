//! Output Preview's plates through `PageRenderer::separate`, on synthetic pages: the plates,
//! overprint, the composite, the output intent's printing condition and hostile input.

use std::sync::Arc;

use pdfcraft_render::{InkInfo, MAX_PLATE_PIXELS, PageRenderer, RenderConfig, Separations, Simulation, check_simulation_profile};

#[path = "../support/synthetic_icc.rs"]
mod synthetic_icc;

const PRESS: &str = "PdfCraft synthetic press";

/// A 40 × 40 pt page with `content`, `resources`, more catalog entries in `catalog`, and
/// `objects` numbered from 5.
fn pdf_with(catalog: &str, content: &str, resources: &str, objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    out.extend_from_slice(format!("1 0 obj << /Type /Catalog /Pages 2 0 R {catalog} >> endobj\n").as_bytes());
    out.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n");
    out.extend_from_slice(
        format!("3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R /Resources << {resources} >> >> endobj\n").as_bytes(),
    );
    out.extend_from_slice(format!("4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n", content.len()).as_bytes());
    for (i, body) in objects.iter().enumerate() {
        out.extend_from_slice(format!("{} 0 obj ", i + 5).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b" endobj\n");
    }
    out.extend_from_slice(b"trailer << /Root 1 0 R >>\n%%EOF");
    out
}

fn page(content: &str, resources: &str) -> Vec<u8> {
    pdf_with("", content, resources, &[])
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >> stream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

fn renderer(pdf: Vec<u8>) -> PageRenderer {
    PageRenderer::new(Arc::new(pdf), RenderConfig::default())
}

fn separate(pdf: Vec<u8>, overprint: bool) -> Separations {
    renderer(pdf).separate(0, 1.0, overprint).expect("separates")
}

fn names(s: &Separations) -> Vec<&str> {
    s.inks.iter().map(InkInfo::name).collect()
}

/// Each ink's coverage at device pixel (x, y), in whole percent.
fn at(s: &Separations, x: u32, y: u32) -> Vec<u32> {
    s.coverage_at(x, y, &[]).expect("on the page").inks.iter().map(|c| c.round() as u32).collect()
}

fn gold() -> String {
    "/ColorSpace << /CS0 [/Separation /Gold /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.3 1 0] /N 1 >>] >>".into()
}

fn rgb(p: &[u8], x: usize, y: usize) -> [u8; 3] {
    let i = (y * 40 + x) * 4;
    assert_eq!(p[i + 3], 255);
    [p[i], p[i + 1], p[i + 2]]
}

#[test]
fn each_process_ink_has_a_plate_and_a_spot_colour_its_own() {
    let s = separate(page("0.2 0.4 0.6 0.8 k 0 0 40 40 re f", ""), true);
    assert_eq!(names(&s), ["Cyan", "Magenta", "Yellow", "Black"]);
    assert_eq!(at(&s, 20, 20), [20, 40, 60, 80]);

    let content = "0 0 0 1 k 0 0 40 40 re f /CS0 cs 0.5 scn 10 10 20 20 re f";
    let s = separate(page(content, &gold()), true);
    assert_eq!(names(&s), ["Cyan", "Magenta", "Yellow", "Black", "Gold"]);
    assert!(s.inks[4].is_spot() && !s.inks[3].is_spot());
    assert_eq!(at(&s, 20, 20), [0, 0, 0, 0, 50], "knocked out under the spot colour");
    assert_eq!(at(&s, 2, 2), [0, 0, 0, 100, 0]);
}

#[test]
fn overprint_keeps_what_a_colour_does_not_specify_and_switching_it_off_knocks_out() {
    let resources = format!("{} /ExtGState << /GS1 << /op true >> >>", gold());
    let pdf = page("0 0 0 1 k 0 0 40 40 re f /GS1 gs /CS0 cs 0.5 scn 10 10 20 20 re f", &resources);
    assert_eq!(at(&separate(pdf.clone(), true), 20, 20), [0, 0, 0, 100, 50]);
    assert_eq!(at(&separate(pdf, false), 20, 20), [0, 0, 0, 0, 50]);
}

#[test]
fn total_area_coverage_follows_the_enabled_inks() {
    let s = separate(page("0.6 0.5 0.5 1 k 0 0 20 40 re f 0.2 0 0 0 k 20 0 20 40 re f", ""), true);
    let stats = s.stats(&[]);
    assert!((stats.max_total - 260.0).abs() < 1.5, "{}", stats.max_total);
    assert!(stats.max_total_at.is_some_and(|(x, _)| x < 20));
    assert!((s.coverage_at(10, 20, &[false, true, true, true]).unwrap().total - 200.0).abs() < 1.5, "cyan left out");
    let over = s.above(250.0, &[]);
    assert!(over.mask[20 * 40 + 10] && !over.mask[20 * 40 + 30]);
    assert_eq!(s.above(270.0, &[]).count, 0);
    let no_cyan = [false, true, true, true];
    let stats = s.stats(&no_cyan);
    assert!((stats.max_total - 200.0).abs() < 1.5, "cyan left out: {}", stats.max_total);
    assert!(stats.max_total_at.is_some_and(|(x, _)| x < 20));
    assert_eq!(s.above(250.0, &no_cyan).count, 0, "no pixel is over 250 once cyan is left out");
    assert_eq!(s.above(250.0, &[]).count, 20 * 40, "the left half is over 250 with every ink");
}

#[test]
fn the_composite_shows_the_inks_and_marks_the_pixels_over_the_limit() {
    let s = separate(page("0.6 0.5 0.5 1 k 0 0 20 40 re f /CS0 cs 1 scn 20 0 20 40 re f", &gold()), true);
    let plain = s.composite(&[], None);
    assert_ne!(rgb(&plain, 30, 20), [255, 255, 255], "the spot colour shows");
    assert_eq!(rgb(&s.composite(&[true, true, true, true, false], None), 30, 20), [255, 255, 255], "Gold switched off");
    let marked = s.composite(&[], Some((250.0, [0, 255, 0])));
    assert_eq!(rgb(&marked, 10, 20), [0, 255, 0]);
    assert_eq!(rgb(&marked, 30, 20), rgb(&plain, 30, 20));
    assert_eq!(s.film(3).map(|f| rgb(&f, 10, 20)), Some([0, 0, 0]), "solid black film");
}

#[test]
fn hostile_input_is_an_error_not_a_panic() {
    assert!(renderer(b"not a pdf".to_vec()).separate(0, 1.0, true).is_err());
    assert!(renderer(page("0 g", "")).separate(3, 1.0, true).is_err());
    assert!(renderer(page("0 0 0 1 k 0 0 40 40 re f", "")).separate(0, 1.0, true).is_ok(), "the guarded cases below are not all errors");
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY, 1e9] {
        // Any scale gives plates within the pixel cap, or an error; never a panic.
        if let Ok(s) = renderer(page("0 0 0 1 k 0 0 40 40 re f", "")).separate(0, scale, true) {
            assert!(s.width >= 1 && (s.width as f32) * (s.height as f32) <= MAX_PLATE_PIXELS * 1.01, "{scale}: {}×{}", s.width, s.height);
        }
    }
    let resources = "/ColorSpace << /A [/DeviceN [] /DeviceGray 0] /B [/Separation] /C [/Indexed /DeviceCMYK 300 <00>] >> /ExtGState << /G << /OP 7 /OPM /X /op (y) >> >>";
    if let Ok(s) = renderer(page("/G gs /A cs 1 scn 0 0 9 9 re f /B cs 1 scn /C cs 255 scn 0 0 40 40 re f", resources)).separate(0, 1.0, true) {
        assert!(s.coverage_at(40, 0, &[]).is_none(), "past the right edge");
        assert!(s.pixel_at(f32::NAN, 0.0).is_none());
    }
}

fn pressed(content: &str, profile: Vec<u8>) -> Vec<u8> {
    let intent = "/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Synthetic 1) /DestOutputProfile 5 0 R >>]";
    pdf_with(intent, content, "", &[profile])
}

#[test]
fn process_colour_separates_through_the_output_intents_profile_and_says_so() {
    let content = "0.5 0.5 0.5 rg 0 0 40 40 re f";
    let s = separate(pressed(content, stream("/N 4", &synthetic_icc::cmyk_profile(PRESS, true))), true);
    assert_eq!(s.simulation, Simulation::OutputIntent { profile: PRESS.into(), condition: Some("Synthetic 1".into()) });
    assert_eq!(s.simulation.label(), PRESS);
    // The press prints a neutral gray with equal inks, where the device formulas use black alone.
    let press = synthetic_icc::btoa(synthetic_icc::srgb_gray_lightness(0.5), 0.0, 0.0);
    let got = at(&s, 20, 20);
    for (g, want) in got.iter().zip(press) {
        assert!(g.abs_diff((want * 100.0).round() as u32) <= 2, "{got:?}");
    }
    // Shown through the same profile, that gray is the gray the page asked for.
    let shown = rgb(&s.composite(&[], None), 20, 20);
    assert!(shown.iter().all(|c| c.abs_diff(128) <= 4), "{shown:?}");

    let plain = separate(page(content, ""), true);
    assert_eq!(at(&plain, 20, 20), [0, 0, 0, 50]);
    assert_eq!(plain.simulation, Simulation::DeviceFormulas);
    assert_eq!(plain.simulation.label(), "device formulas");
    assert_ne!(plain.inks[0].swatch, s.inks[0].swatch, "the swatches follow the printing condition");
}

#[test]
fn an_unusable_output_intent_profile_falls_back_to_the_device_formulas() {
    let whole = synthetic_icc::cmyk_profile(PRESS, true);
    for profile in [
        stream("/N 1", &synthetic_icc::gray_profile("Gray")),
        stream("/N 4", &synthetic_icc::cmyk_profile("Proofing only", false)),
        stream("/N 4", b"not a profile"),
        stream("/N 4", &whole[..300]),
        b"<< /N 4 >>".to_vec(),
    ] {
        let s = separate(pressed("0.5 0.5 0.5 rg 0 0 40 40 re f", profile), true);
        assert_eq!(s.simulation, Simulation::DeviceFormulas);
        assert_eq!(at(&s, 20, 20), [0, 0, 0, 50]);
    }
}

/// A profile that can print to (BToA) but not show (no AToB) would leave plates from the press
/// beside a composite and swatches from another conversion; it is refused instead.
#[test]
fn an_output_intent_profile_that_cannot_be_shown_is_refused() {
    let profile = stream("/N 4", &synthetic_icc::cmyk_profile_print_only(PRESS));
    let pdf = pressed("0.5 0.5 0.5 rg 0 0 40 40 re f", profile);
    let err = renderer(pdf).separate(0, 1.0, true).expect_err("refused");
    assert!(err.contains("screen colour"), "{err}");
}

fn loaded(pdf: &[u8], profile: Vec<u8>) -> Separations {
    Separations::with_profile(pdf, 0, 72.0, true, Some(profile.into())).expect("separates")
}

#[test]
fn a_loaded_profile_shows_the_plates_in_place_of_the_output_intents() {
    let doc = pressed("0 0 0 1 k 0 0 40 40 re f", stream("/N 4", &synthetic_icc::cmyk_profile(PRESS, true)));
    let own = separate(doc.clone(), true);
    let s = loaded(&doc, synthetic_icc::cmyk_profile_faint("Faint press"));
    assert_eq!(s.simulation, own.simulation, "colour still separates through the output intent");
    assert_eq!(at(&s, 20, 20), at(&own, 20, 20));
    assert!(rgb(&s.composite(&[], None), 20, 20)[0] > rgb(&own.composite(&[], None), 20, 20)[0] + 20);
    assert_ne!(s.inks[3].swatch, own.inks[3].swatch);
}

#[test]
fn a_loaded_profile_shows_plates_from_an_output_intent_that_cannot_be_shown() {
    let doc = pressed("0.5 0.5 0.5 rg 0 0 40 40 re f", stream("/N 4", &synthetic_icc::cmyk_profile_print_only(PRESS)));
    let s = loaded(&doc, synthetic_icc::cmyk_profile_faint("Faint press"));
    assert!(matches!(s.simulation, Simulation::OutputIntent { .. }), "{:?}", s.simulation);
}

#[test]
fn without_an_output_intent_colour_separates_through_the_loaded_profile() {
    let s = loaded(&page("0.5 0.5 0.5 rg 0 0 40 40 re f", ""), synthetic_icc::cmyk_profile(PRESS, true));
    assert_eq!(s.simulation, Simulation::Profile { profile: PRESS.into() });
    let press = synthetic_icc::btoa(synthetic_icc::srgb_gray_lightness(0.5), 0.0, 0.0);
    let got = at(&s, 20, 20);
    for (g, want) in got.iter().zip(press) {
        assert!(g.abs_diff((want * 100.0).round() as u32) <= 2, "{got:?}");
    }
    let shown = rgb(&s.composite(&[], None), 20, 20);
    assert!(shown.iter().all(|c| c.abs_diff(128) <= 4), "{shown:?}");
}

#[test]
fn a_profile_that_cannot_simulate_is_refused() {
    assert!(check_simulation_profile(&synthetic_icc::cmyk_profile(PRESS, true)).is_ok());
    for profile in [
        synthetic_icc::gray_profile("Gray"),
        synthetic_icc::cmyk_profile("Proofing only", false),
        synthetic_icc::cmyk_profile_print_only(PRESS),
        b"not a profile".to_vec(),
        vec![0; (16 << 20) + 1],
    ] {
        assert!(check_simulation_profile(&profile).is_err());
    }
}
