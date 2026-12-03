#[path = "print_acceptance/fixture.rs"]
mod fixture;

use craft_print::{
    Cancel, DriverSettings, Job, WindowsPaperChoice, rgb, submit_to_windows_form_cancellable,
    windows_form_for_settings, windows_paper_choices,
};
use serde_json::{Value, json};

fn describe(choice: &WindowsPaperChoice) -> Value {
    json!({
        "id": choice.form.as_ref().map(|form| form.id()),
        "name": choice.paper.name,
        "width_pt": choice.paper.width,
        "height_pt": choice.paper.height,
    })
}

fn same_size(left: &WindowsPaperChoice, right: &WindowsPaperChoice) -> bool {
    let sides = |row: &WindowsPaperChoice| {
        (row.paper.width.min(row.paper.height), row.paper.width.max(row.paper.height))
    };
    let (left_short, left_long) = sides(left);
    let (right_short, right_long) = sides(right);
    // 250 micrometres in points, matching the catalog's sheet tolerance.
    let tolerance = 250.0 * 72.0 / 25_400.0;
    (left_short - right_short).abs() <= tolerance && (left_long - right_long).abs() <= tolerance
}

fn equal_size_pairs(choices: &[WindowsPaperChoice]) -> Vec<[Value; 2]> {
    let mut pairs = Vec::new();
    for (index, left) in choices.iter().enumerate() {
        for right in &choices[index + 1..] {
            if left.form.is_some() && right.form.is_some() && same_size(left, right) {
                assert_ne!(left.form, right.form, "two native choices share a qualified form");
                pairs.push([describe(left), describe(right)]);
            }
        }
    }
    pairs
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, queue, rest @ ..] = args.as_slice() else { return Err("expected mode and queue".into()) };
    let choices: Vec<WindowsPaperChoice> = windows_paper_choices(queue);
    if mode == "resolve" {
        let [dev_mode_path] = rest else { return Err("expected a DEVMODE file".into()) };
        let settings = DriverSettings::new(queue, rgb::DevMode::from_bytes(std::fs::read(dev_mode_path)?)?);
        let form = windows_form_for_settings(&settings, &choices);
        let remaining: Vec<_> = choices.iter().filter(|row| row.form.as_ref() != form).cloned().collect();
        let without_match = windows_form_for_settings(&settings, &remaining);
        let selected = form.and_then(|selected| choices.iter().find(|row| row.form.as_ref() == Some(selected)));
        println!("{}", json!({
            "form": selected.map(describe),
            "id_without_matching_row": without_match.map(|row| row.id()),
        }));
        return Ok(());
    }
    assert!(rest.is_empty(), "unexpected arguments");
    if mode == "catalog" {
        assert!(!choices.is_empty(), "the native catalog is empty");
        println!("{}", json!({
            "native_catalog_size": choices.len(),
            "native_equal_size_pairs": equal_size_pairs(&choices),
        }));
        return Ok(());
    }
    let letter = choices
        .iter()
        .filter(|row| row.paper.name.eq_ignore_ascii_case("Letter"))
        .find(|row| row.form.is_some())
        .ok_or("queue has no named Letter")?;
    let form = letter.form.as_ref().ok_or("Letter has no qualified form")?;
    if mode == "default" {
        let settings = DriverSettings::new(queue, rgb::default_settings(queue)?);
        let resolved = windows_form_for_settings(&settings, &choices).ok_or("the driver default did not resolve to a qualified form")?;
        assert_eq!(resolved, form);
        let schema = "http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords";
        assert_eq!(resolved.id(), format!("{}:{schema}NorthAmericaLetter", schema.len()));
        assert!((letter.paper.width - 612.0).abs() <= 0.71);
        assert!((letter.paper.height - 792.0).abs() <= 0.71);

        let alternatives: Vec<_> = choices.iter().filter(|row| row.form.as_ref() != Some(form)).cloned().collect();
        assert!(windows_form_for_settings(&settings, &alternatives).is_none());
        let mut duplicate = choices.clone();
        duplicate.push(letter.clone());
        assert!(windows_form_for_settings(&settings, &duplicate).is_none());
        println!("{}", json!({
            "native_default": describe(letter),
            "native_catalog_size": choices.len(),
            "native_equal_size_pairs": equal_size_pairs(&choices),
            "native_default_size_alternatives": alternatives.iter().filter(|row| same_size(letter, row)).map(describe).collect::<Vec<_>>(),
            "synthetic_duplicate_identity_rejected": true,
        }));
        return Ok(());
    }
    let pdf = fixture::pdf(&[2, 4], false);
    let job = Job { printer: Some(queue.clone()), title: format!("form progress {mode}"), ..Job::default() };
    if mode == "measure" {
        let edges = form.exact_margins_mm(&job, (612.0, 792.0)).ok_or("no validated Letter geometry")?;
        assert!(edges.iter().all(|edge| edge.is_finite() && *edge >= 0.0));
        assert!(form.exact_margins_mm(&job, (400.0, 500.0)).is_none());
        let other_queue = Job { printer: Some(format!("{queue}-missing")), ..job.clone() };
        assert!(form.exact_margins_mm(&other_queue, (612.0, 792.0)).is_none());
        println!("{edges:?}");
        return Ok(());
    }
    let token = Cancel::new();
    if mode == "cancel" {
        assert!(token.cancel());
    } else {
        assert_eq!(mode, "print");
    }
    let mut updates = Vec::new();
    let result = submit_to_windows_form_cancellable(&pdf, &job, form, &mut |i, n| updates.push((i, n)), &token);
    if mode == "cancel" {
        let error = result.expect_err("cancelled job submitted").to_string();
        assert!(error.contains("cancelled before anything was sent"), "{error}");
        println!("cancelled form {}: {error}", form.id());
    } else {
        let receipt = result?;
        assert_eq!(updates.first(), Some(&(0, 2)), "{updates:?}");
        assert_eq!(updates.last(), Some(&(2, 2)), "{updates:?}");
        assert!(updates.windows(2).all(|p| p[0].0 <= p[1].0));
        println!("selected form {}: {receipt}; updates {updates:?}", form.id());
    }
    Ok(())
}
