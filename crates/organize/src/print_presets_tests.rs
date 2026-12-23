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
    assert!(p.ignored.iter().any(|n| n.starts_with("NumCopies: 0")));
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
fn a_huge_copy_count_does_not_overflow() {
    let p = print_presets(&doc_with("<< /NumCopies 99999999999 >>"));
    assert_eq!(p.copies, Some(u32::MAX));
    let job = merge_print_presets(PrintRequest::default(), &p, 1, false);
    assert_eq!(job.copies, MAX_PRINT_COPIES);
    assert_eq!(job.notes, [PresetNote::CopiesClamped { asked: u32::MAX }, PresetNote::Copies(MAX_PRINT_COPIES)]);
}

fn presets(doc: &str) -> PrintPresets {
    print_presets(&doc_with(doc))
}

#[test]
fn presets_fill_only_what_the_job_left_unset() {
    let p = presets("<< /Duplex /DuplexFlipLongEdge /NumCopies 4 /PrintPageRange [2 3] /PickTrayByPDFSize true >>");
    let job = merge_print_presets(PrintRequest::default(), &p, 5, false);
    assert_eq!((job.copies, job.duplex, job.pages.as_str(), job.pick_tray), (4, PresetDuplex::FlipLongEdge, "2-3", true));
    let own =
        PrintRequest { copies: Some(2), duplex: Some(PresetDuplex::Simplex), pages: Some("1".into()), pick_tray: true, ..PrintRequest::default() };
    let job = merge_print_presets(own, &p, 5, false);
    assert_eq!((job.copies, job.duplex, job.pages.as_str()), (2, PresetDuplex::Simplex, "1"));
    assert!(job.notes.is_empty());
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
    assert_eq!(job.pages, "1-2,4-5");
    assert!(job.notes.contains(&PresetNote::RangePastEnd { first: 7, last: 8, page_count: 5 }));
    let none = merge_print_presets(PrintRequest::default(), &presets("<< /PrintPageRange [9 9] >>"), 5, false);
    assert_eq!(none.pages, "all");
}

#[test]
fn a_boundary_other_than_the_crop_box_is_reported_not_honoured() {
    let job = merge_print_presets(PrintRequest::default(), &presets("<< /PrintArea /MediaBox /PrintClip /CropBox >>"), 1, false);
    assert_eq!(job.notes, [PresetNote::PrintAreaNotHonoured(PresetBoundary::MediaBox)]);
}
