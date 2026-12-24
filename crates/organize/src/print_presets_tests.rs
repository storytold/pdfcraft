// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;

/// A one-page document whose catalog carries `viewer_prefs` as its `/ViewerPreferences`.
fn doc_with(viewer_prefs: &str) -> Document {
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R /ViewerPreferences {viewer_prefs} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

#[test]
fn a_document_without_presets_reads_empty() {
    let doc = doc_with("<< /HideToolbar true >>");
    let p = print_presets(&doc);
    assert!(p.is_empty() && p.ignored.is_empty());
}

#[test]
fn every_print_entry_is_read() {
    let doc = doc_with(
        "<< /PrintScaling /None /Enforce [/PrintScaling] /Duplex /DuplexFlipShortEdge /PickTrayByPDFSize true \
         /PrintPageRange [1 2 5 5] /NumCopies 3 /PrintArea /TrimBox /PrintClip /CropBox >>",
    );
    let p = print_presets(&doc);
    assert_eq!(p.scaling, Some(PresetScaling::None));
    assert!(p.scaling_enforced);
    assert_eq!(p.duplex, Some(PresetDuplex::FlipShortEdge));
    assert_eq!(p.pick_tray_by_pdf_size, Some(true));
    assert_eq!(p.page_ranges, [(1, 2), (5, 5)]);
    assert_eq!(p.copies, Some(3));
    assert_eq!((p.print_area, p.print_clip), (Some(PresetBoundary::TrimBox), Some(PresetBoundary::CropBox)));
    assert!(p.ignored.is_empty());
}

#[test]
fn enforce_counts_only_with_actual_size() {
    let p = print_presets(&doc_with("<< /PrintScaling /AppDefault /Enforce [/PrintScaling] >>"));
    assert_eq!(p.scaling, Some(PresetScaling::AppDefault));
    assert!(!p.scaling_enforced);
}

#[test]
fn malformed_entries_read_as_absent_and_are_named() {
    let doc = doc_with("<< /PrintScaling 3 /Duplex /Sideways /PickTrayByPDFSize 1 /NumCopies 0 /PrintPageRange [3 1 0 4 7] /PrintArea /Bogus >>");
    let p = print_presets(&doc);
    assert!(p.is_empty());
    assert_eq!(p.ignored.len(), 8, "{:?}", p.ignored);
    assert!(p.ignored.iter().any(|n| n.starts_with("NumCopies: 0 is outside 2 to 5")));
    assert!(p.ignored.iter().any(|n| n.contains("odd number")));
}

#[test]
fn a_huge_range_array_is_capped() {
    let many = "1 1 ".repeat(MAX_RANGE_ENTRIES);
    let p = print_presets(&doc_with(&format!("<< /PrintPageRange [{many}] >>")));
    assert_eq!(p.page_ranges.len(), MAX_RANGE_ENTRIES / 2);
    assert_eq!(p.ignored.len(), 1);
}

#[test]
fn only_two_to_five_copies_are_taken() {
    for n in ["99999999999", "500", "6", "1", "-3"] {
        let p = print_presets(&doc_with(&format!("<< /NumCopies {n} >>")));
        assert_eq!(p.copies, None, "{n}");
        assert!(p.ignored.iter().any(|i| i.contains("outside 2 to 5")), "{n}: {:?}", p.ignored);
        let job = merge_print_presets(PrintRequest::default(), &p, 1, false);
        assert_eq!(job.copies, 1, "{n}");
    }
    for n in 2..=5u32 {
        assert_eq!(print_presets(&doc_with(&format!("<< /NumCopies {n} >>"))).copies, Some(n));
    }
}

#[test]
fn a_malformed_enforce_is_named_even_without_actual_size() {
    for (vp, why) in [
        ("<< /PrintScaling /None /Enforce 3 >>", "Enforce: not an array"),
        ("<< /Enforce /PrintScaling >>", "Enforce: not an array"),
        ("<< /Enforce [3] >>", "Enforce: an entry is not a name"),
        ("<< /PrintScaling /AppDefault /Enforce [/PrintScaling 4] >>", "Enforce: an entry is not a name"),
    ] {
        let p = presets(vp);
        assert!(p.ignored.iter().any(|i| i == why), "{vp}: {:?}", p.ignored);
        assert!(!p.scaling_enforced, "{vp}");
    }
    assert!(presets("<< /PrintScaling /None /Enforce [/Other /PrintScaling] >>").scaling_enforced);
    assert!(presets("<< /PrintScaling /None /Enforce [/Other] >>").ignored.is_empty());
}

#[test]
fn view_preferences_that_are_not_a_dictionary_are_named() {
    let p = presets("[1 2]");
    assert!(p.is_empty());
    assert_eq!(p.ignored, ["ViewerPreferences: not a dictionary"]);
}

#[test]
fn past_the_cap_the_notes_say_more_were_left_out() {
    let mut p = presets("<< /Duplex /Sideways /PrintScaling 3 >>");
    for i in 0..60 {
        p.ignore(format!("extra {i}"));
    }
    assert_eq!(p.ignored.len(), MAX_IGNORED);
    assert_eq!(p.ignored.last().map(String::as_str), Some("more unusable entries were left out"));
}

fn presets(doc: &str) -> PrintPresets {
    print_presets(&doc_with(doc))
}

#[test]
fn presets_fill_only_what_the_job_left_unset() {
    let p = presets("<< /Duplex /DuplexFlipLongEdge /NumCopies 4 /PrintPageRange [2 3] /PickTrayByPDFSize true >>");
    let job = merge_print_presets(PrintRequest::default(), &p, 5, false);
    assert_eq!((job.copies, job.duplex, job.pages.as_deref(), job.pick_tray), (4, PresetDuplex::FlipLongEdge, Some("(2)-(3)"), true));
    let own = PrintRequest {
        copies: Some(2),
        duplex: Some(PresetDuplex::Simplex),
        pages: Some("1".into()),
        pick_tray: Some(true),
        ..PrintRequest::default()
    };
    let job = merge_print_presets(own, &p, 5, false);
    assert_eq!((job.copies, job.duplex, job.pages.as_deref()), (2, PresetDuplex::Simplex, Some("1")));
    assert!(job.notes.is_empty());
}

#[test]
fn an_explicit_no_pick_tray_stays_off() {
    let p = presets("<< /PickTrayByPDFSize true >>");
    let off = PrintRequest { pick_tray: Some(false), ..PrintRequest::default() };
    let job = merge_print_presets(off, &p, 1, false);
    assert!(!job.pick_tray);
    assert!(job.notes.is_empty());
    assert!(merge_print_presets(PrintRequest::default(), &p, 1, false).pick_tray);
}

#[test]
fn ignoring_presets_names_an_unusable_only_document() {
    let p = presets("<< /Duplex /Sideways >>");
    let job = merge_print_presets(PrintRequest::default(), &p, 1, true);
    assert_eq!(job.notes, [PresetNote::AllIgnored]);
}

#[test]
fn actual_size_yields_to_a_chosen_scale_unless_enforced() {
    let soft = presets("<< /PrintScaling /None >>");
    let chosen = PrintRequest { scale: Some(PrintScale::Shrink), ..PrintRequest::default() };
    assert_eq!(merge_print_presets(chosen.clone(), &soft, 1, false).scale, PrintScale::Shrink);
    assert_eq!(merge_print_presets(PrintRequest::default(), &soft, 1, false).scale, PrintScale::Actual);
    let hard = presets("<< /PrintScaling /None /Enforce [/PrintScaling] >>");
    let job = merge_print_presets(PrintRequest { scale_percent: Some(50), ..chosen }, &hard, 1, false);
    assert_eq!((job.scale, job.scale_percent), (PrintScale::Actual, None));
    assert_eq!(job.notes, [PresetNote::ActualSize { enforced: true }]);
}

#[test]
fn ignoring_the_presets_overrides_even_an_enforced_one() {
    let hard = presets("<< /PrintScaling /None /Enforce [/PrintScaling] /NumCopies 9 >>");
    let job = merge_print_presets(PrintRequest::default(), &hard, 1, true);
    assert_eq!((job.scale, job.copies), (PrintScale::Fit, 1));
    assert_eq!(job.notes, [PresetNote::AllIgnored, PresetNote::EnforcedOverridden]);
}

#[test]
fn ranges_are_clipped_to_the_document() {
    let p = presets("<< /PrintPageRange [1 2 4 9 7 8] >>");
    let job = merge_print_presets(PrintRequest::default(), &p, 5, false);
    assert_eq!(job.pages.as_deref(), Some("(1)-(2),(4)-(5)"));
    assert!(job.notes.contains(&PresetNote::RangesPastEnd { count: 1, first: 7, last: 8, page_count: 5 }));
    let none = merge_print_presets(PrintRequest::default(), &presets("<< /PrintPageRange [9 9] >>"), 5, false);
    assert_eq!(none.pages, None);
}

#[test]
fn a_hand_built_range_that_is_not_one_is_left_out_with_a_note() {
    let mut p = presets("<< /PrintPageRange [1 1] >>");
    p.page_ranges = vec![(0, 2), (3, 2), (2, 2), (4, 5)];
    let job = merge_print_presets(PrintRequest::default(), &p, 5, false);
    assert_eq!(job.pages.as_deref(), Some("(2),(4)-(5)"));
    assert_eq!(job.preset_positions, [(2, 2), (4, 5)]);
    let unusable = job.notes.iter().filter(|n| matches!(n, PresetNote::Unusable(_))).count();
    assert_eq!(unusable, 2, "{:?}", job.notes);
}

#[test]
fn many_past_end_ranges_make_one_note() {
    let many = "9 9 ".repeat(300);
    let job = merge_print_presets(PrintRequest::default(), &presets(&format!("<< /PrintPageRange [{many}] >>")), 5, false);
    assert_eq!(job.notes.len(), 1, "{:?}", job.notes);
    assert!(matches!(job.notes[0], PresetNote::RangesPastEnd { count: 300, .. }));
}

#[test]
fn a_boundary_other_than_the_crop_box_is_reported_not_honoured() {
    let job = merge_print_presets(PrintRequest::default(), &presets("<< /PrintArea /MediaBox /PrintClip /CropBox >>"), 1, false);
    assert_eq!(job.notes, [PresetNote::PrintAreaNotHonoured(PresetBoundary::MediaBox)]);
}

#[test]
fn preset_pages_are_also_given_as_label_free_positions() {
    let p = presets("<< /PrintPageRange [2 2 4 9] >>");
    let job = merge_print_presets(PrintRequest::default(), &p, 5, false);
    assert_eq!(job.preset_positions, [(2, 2), (4, 5)]);
    let own = PrintRequest { pages: Some("1".into()), ..PrintRequest::default() };
    assert!(merge_print_presets(own, &p, 5, false).preset_positions.is_empty());
}

#[test]
fn a_hand_built_copy_count_stays_within_the_documented_range() {
    let mut p = presets("<< >>");
    p.copies = Some(0);
    assert_eq!(merge_print_presets(PrintRequest::default(), &p, 1, false).copies, 1);
    p.copies = Some(1000);
    assert_eq!(merge_print_presets(PrintRequest::default(), &p, 1, false).copies, 999);
    p.copies = Some(7);
    assert_eq!(merge_print_presets(PrintRequest::default(), &p, 1, false).copies, 7);
}

#[test]
fn ranges_selecting_more_pages_than_a_job_takes_are_reported_and_kept() {
    let many = "1 200 ".repeat(512);
    let job = merge_print_presets(PrintRequest::default(), &presets(&format!("<< /PrintPageRange [{many}] >>")), 200, false);
    assert_eq!(job.preset_positions.len(), 512, "positions are kept, not truncated");
    assert!(job.notes.contains(&PresetNote::SelectionTooLarge { selected: 512 * 200, limit: crate::MAX_PRINT_SELECTED }), "{:?}", job.notes);
}
