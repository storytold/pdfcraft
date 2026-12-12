use craft::print::ui::PrintSheet;
use craft_ui::runtime::env::Label;
use egui::{Rect, pos2, vec2};
use pdfcraft_engine::print::{Layout, Orientation, Settings, SizeMode, layout};

use super::Imageable;
use crate::workflows::print_ui::sheet::add_imageable;

#[test]
fn exact_layout_marks_the_measured_outline_and_warns_about_other_sheets() {
    let size = (612.0, 792.0);
    let area = Imageable { size, margins: [5.0, 10.0, 15.0, 20.0] };
    for mode in [SizeMode::Actual, SizeMode::Custom(100.0)] {
        let settings = Settings { pages: vec![0, 1], paper: size, layout: Layout::Size(mode), ..Default::default() };
        let sheets = layout(&[(500.0, 700.0), size], &settings).unwrap();
        assert!(!area.clips(&sheets[0], false));
        assert!(area.clips(&sheets[1], false));
        let sheet = PrintSheet::pages(vec2(612.0, 792.0), Vec::new(), Label::default());
        let sheet = add_imageable(sheet, Some(area), &sheets[0], &sheets);
        assert_eq!(sheet.printable, Some(Rect::from_min_max(pos2(5.0, 20.0), pos2(597.0, 782.0))));
        assert_eq!(sheet.notes.len(), 1, "warn even when the shown page fits");
    }
}

#[test]
fn measured_landscape_rotates_asymmetric_edges_and_full_bleed_preserves_the_page() {
    let size = (612.0, 792.0);
    let sheet_size = (792.0, 612.0);
    let settings =
        Settings { pages: vec![0], paper: size, layout: Layout::Size(SizeMode::Actual), orientation: Orientation::Landscape, ..Default::default() };
    let sheets = layout(&[sheet_size], &settings).unwrap();
    let preview = || PrintSheet::pages(vec2(792.0, 612.0), Vec::new(), Label::default());
    let measured = Imageable { size, margins: [5.0, 10.0, 15.0, 20.0] };
    let sheet = add_imageable(preview(), Some(measured), &sheets[0], &sheets);
    assert_eq!(sheet.printable, Some(Rect::from_min_max(pos2(10.0, 5.0), pos2(772.0, 597.0))));
    assert_eq!(sheet.notes.len(), 1);
    let full_bleed = Imageable { size, margins: [0.0; 4] };
    let wrong_size = Imageable { size: (595.0, 842.0), ..measured };
    let invalid = Imageable { margins: [f64::NAN, 1.0, 1.0, 1.0], ..measured };
    for area in [None, Some(full_bleed), Some(wrong_size), Some(invalid)] {
        let sheet = add_imageable(preview(), area, &sheets[0], &sheets);
        assert!(sheet.printable.is_none());
        assert!(sheet.notes.is_empty());
    }
}
