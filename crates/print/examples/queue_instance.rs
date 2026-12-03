use pdfcraft_print::{printer_paper_info, spool};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [printer, width, height, input] = args.as_slice() else { panic!("destination width height input-file") };
    let width: f64 = width.parse().unwrap();
    let height: f64 = height.parse().unwrap();
    let (papers, default) = printer_paper_info(printer);
    let (label, (w, h)) = default.unwrap_or_else(|| panic!("no default for {printer}: {papers:?}"));
    println!("{printer}: {label} {w} {h} ({} choices)", papers.len());
    assert!((w - width).abs() < 0.6 && (h - height).abs() < 0.6, "{papers:?}");
    assert_eq!(papers.iter().any(|(label, _)| label == "Craft Card"), printer.starts_with("CraftLabel"));
    let job = spool::Job { printer: Some(printer.clone()), title: format!("Paper for {printer}"), options: vec![("media".into(), label)], ..Default::default() };
    println!("{}", spool::submit(&std::fs::read(input).unwrap(), &job).unwrap());
}
