use craft_print::{Job, Scaling};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [queue, file, choice] = args.as_slice() else { return Err("expected queue, PDF and scaling".into()) };
    let scaling = match choice.as_str() {
        "exact" => Scaling::Exact,
        "fit" => Scaling::ShrinkToFit,
        _ => return Err("unknown scaling".into()),
    };
    let job = Job {
        printer: Some(queue.clone()), title: format!("Craft 100mm {choice}"), scaling,
        options: vec![("media".into(), "A4".into()), ("PRINT-SCALING".into(), "auto".into())],
        ..Job::default()
    };
    println!("{}", craft_print::submit(&std::fs::read(file)?, &job)?);
    Ok(())
}
