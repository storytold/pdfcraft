#[path = "print_acceptance/fixture.rs"]
mod fixture;

use craft_print::{Cancel, Job, WindowsPaperChoice, submit_to_windows_form_cancellable, windows_paper_choices};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, queue] = args.as_slice() else { return Err("expected mode and queue".into()) };
    let choices: Vec<WindowsPaperChoice> = windows_paper_choices(queue);
    let form = choices
        .iter()
        .filter(|row| row.paper.name.eq_ignore_ascii_case("Letter"))
        .filter_map(|row| row.form.as_ref())
        .next()
        .ok_or("queue has no named Letter")?;
    let pdf = fixture::pdf(&[2, 4], false);
    let job = Job { printer: Some(queue.clone()), title: format!("form progress {mode}"), ..Job::default() };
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
