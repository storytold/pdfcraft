#[path = "print_acceptance/fixture.rs"]
mod fixture;

use craft_print::{Cancel, DriverSettings, Duplex, Job, rgb, submit_cancellable, xps_driver};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [case, queue, properties @ ..] = args.as_slice() else { return Err("expected case and queue".into()) };
    assert_eq!(xps_driver(queue), Some(false));
    let duplex_default = case == "duplex-default";
    let mut job = Job {
        printer: Some(queue.clone()),
        title: format!("candidate {case}"),
        copies: if case.starts_with("single") { 1 } else { 2 },
        collate: case == "collated",
        duplex: (!duplex_default).then_some(Duplex::Off),
        ..Job::default()
    };
    match (case.as_str(), properties) {
        ("single-properties" | "uncollated-properties", [path]) => {
            let mode = rgb::DevMode::from_bytes(std::fs::read(path)?)?;
            job.driver_settings = Some(DriverSettings::new(queue, mode));
        }
        ("single" | "collated" | "uncollated" | "duplex-default" | "one-page-uncollated", []) => {}
        _ => return Err("unexpected case or Properties arguments".into()),
    }
    let pages: &[u8] = match case.as_str() {
        "duplex-default" => &[1, 2, 3],
        "one-page-uncollated" => &[3],
        _ => &[1, 2, 3, 4],
    };
    let result = submit_cancellable(&fixture::pdf(pages, false), &job, &mut |done, total| println!("progress={done}/{total}"), &Cancel::new())?;
    println!("{result}");
    Ok(())
}
