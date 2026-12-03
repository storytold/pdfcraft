use pdfcraft_engine::print::spool;
use pdfcraft_ui_egui::PrintDraft;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [mode, queue, media, tray] = args.as_slice() {
        if mode == "options" {
            let options = craft::print::printer_options(queue);
            for (key, wanted) in [("MediaType", media), ("InputSlot", tray)] {
                let actual = options.iter().find(|o| o.key == key).map(|o| o.default.as_str());
                assert_eq!(actual, Some(wanted.as_str()), "{queue} {key}");
                println!("{queue} {key}: {wanted}");
            }
            return;
        }
    }
    let [printer, width, height, input] = args.as_slice() else { panic!("destination width height input-file") };
    let width: f64 = width.parse().unwrap();
    let height: f64 = height.parse().unwrap();
    let catalog = spool::printer_paper_catalog(printer);
    let papers = &catalog.papers;
    let default = catalog.default.clone();
    let (label, (w, h)) = default.unwrap_or_else(|| panic!("no default for {printer}: {papers:?}"));
    println!("{printer}: {label} {w} {h} ({} choices)", papers.len());
    assert!((w - width).abs() < 0.6 && (h - height).abs() < 0.6, "{papers:?}");
    assert_eq!(papers.iter().any(|(label, _)| label == "Craft Card"), printer.starts_with("CraftLabel"));
    let expected_key = catalog.media_keys[&label].clone();
    let mut draft = PrintDraft { printer: Some(printer.clone()), ..Default::default() };
    draft.apply_paper_catalog(printer, catalog);
    draft.apply_default_paper(Some((label.clone(), (w, h))));
    assert_eq!(draft.paper_name(), label);
    let job = draft.job("CUPS paper capture");
    assert!(job.options.contains(&("media".into(), expected_key.clone())));
    println!("selected stock {label}, submitted media={expected_key}");
    println!("{}", spool::submit(&std::fs::read(input).unwrap(), &job).unwrap());
}
