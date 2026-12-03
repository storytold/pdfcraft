//! Synthetic four-swatch PDF for the private Windows PostScript queue.
use std::io::Write as _;

const CONTENT: &str = "\
1 0 0 0 k 84 350 82 92 re f\n\
0 1 0 0 k 202 350 82 92 re f\n\
0 0 0 1 k 320 350 82 92 re f\n\
0.6 0.4 0.4 1 k 438 350 82 92 re f\n";

fn chart() -> std::io::Result<Vec<u8>> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 4 0 R >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{CONTENT}endstream", CONTENT.len()),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1)?;
    }
    let table = pdf.len();
    writeln!(pdf, "xref\n0 5\n0000000000 65535 f ")?;
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ")?;
    }
    writeln!(pdf, "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF")?;
    Ok(pdf)
}

struct PrintLog;

impl log::Log for PrintLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().starts_with("craft_print")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("{}: {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("-q") {
        // The capture deliberately tries this executable in place of its converter.
        std::process::exit(42);
    }
    match args.as_slice() {
        [fixture, output] if fixture == "fixture" => std::fs::write(output, chart()?)?,
        [submit, queue, title] if submit == "submit" && queue.starts_with("Craft PS capture imagesetter ") => {
            log::set_logger(&PrintLog)?;
            log::set_max_level(log::LevelFilter::Info);
            let request = craft_print::Job { printer: Some(queue.clone()), title: title.clone(), ..Default::default() };
            let receipt = craft_print::submit_with_progress(&chart()?, &request, &mut |current, total| {
                println!("progress {current}/{total}");
            })?;
            println!("{receipt}");
        }
        _ => return Err("select the isolated Imagesetter QA queue and supply a case title".into()),
    }
    Ok(())
}
