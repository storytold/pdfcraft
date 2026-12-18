//! Optimize can take the programs out of fonts a reader can substitute, when asked.

use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef};
use pdfcraft_engine::{Changes, Edit, EditError, OptimizeReport, Protection, Session, optimize};
use pdfcraft_testkit::Pdf;

const PROGRAM: &[u8] = b"stand-in font program, never parsed";

/// One page drawing two embedded TrueType fonts: `Bookish` (WinAnsi, substitutable) and
/// `Glyphs` (symbolic, so it keeps its program). `with_bookish` leaves the first one out.
fn fixture(with_bookish: bool) -> Vec<u8> {
    let widths = format!("[{}]", vec!["500"; 95].join(" "));
    let descriptor = |name: &str, flags: u32, program: usize| {
        format!(
            "<< /Type /FontDescriptor /FontName /{name} /Flags {flags} /FontBBox [0 -200 1000 900] /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 {program} 0 R >>"
        )
    };
    let dict = |name: &str, encoding: &str, descriptor: usize| {
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /{name} /FirstChar 32 /LastChar 126 /Widths {widths} {encoding} /FontDescriptor {descriptor} 0 R >>"
        )
    };
    let mut resources = String::from("/F2 8 0 R");
    if with_bookish {
        resources.push_str(" /F1 9 0 R");
    }
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << {resources} >> >> /Contents 4 0 R >>"))
        .stream("", "BT /F1 24 Tf 72 700 Td (Searchable words) Tj /F2 24 Tf 0 -40 Td (More) Tj ET")
        .stream("", PROGRAM)
        .stream("", PROGRAM)
        .obj(descriptor("Glyphs", 4, 6))
        .obj(dict("Glyphs", "", 7))
        .obj(dict("KLMNOP+Bookish", "/Encoding /WinAnsiEncoding", 10))
        .obj(descriptor("KLMNOP+Bookish", 32, 5))
        .build()
}

/// How many font dictionaries' descriptors still point at an embedded program.
fn programs(bytes: &Arc<Vec<u8>>) -> usize {
    let doc = Document::open(bytes.clone()).expect("the optimized copy opens");
    doc.object_numbers()
        .into_iter()
        .filter_map(|n| doc.get(ObjRef::new(n, doc.generation(n))).as_dict().cloned())
        .filter(|d| [&b"FontFile"[..], b"FontFile2", b"FontFile3"].iter().any(|k| d.contains(k)))
        .count()
}

fn optimized(bytes: Vec<u8>, unembed: bool) -> (Arc<Vec<u8>>, OptimizeReport) {
    let mut s = Session::new();
    let id = s.open("fonts.pdf", None, Arc::new(bytes), None).expect("opens");
    s.optimize_job(id, &optimize::Settings::default(), &[]).expect("job").unembed_fonts(unembed).run(|_| true).expect("optimizes")
}

#[test]
fn unembedding_leaves_fewer_font_programs_than_plain_optimizing() {
    let (plain, plain_report) = optimized(fixture(true), false);
    let (lean, lean_report) = optimized(fixture(true), true);
    assert!(programs(&lean) < programs(&plain), "{} !< {}", programs(&lean), programs(&plain));
    assert!(programs(&lean) > 0, "the symbolic font keeps its program");
    assert_eq!(plain_report.unembedded_fonts, 0);
    assert!(lean_report.unembedded_fonts > 0);
}

#[test]
fn asking_to_unembed_with_no_font_that_qualifies_is_not_an_error() {
    let (plain, _) = optimized(fixture(false), false);
    let (lean, report) = optimized(fixture(false), true);
    assert_eq!(report.unembedded_fonts, 0);
    assert_eq!(programs(&lean), programs(&plain));
}

#[test]
fn unembedding_needs_permission_to_change_the_document() {
    let mut s = Session::new();
    let id = s.open("fonts.pdf", None, Arc::new(fixture(true)), None).expect("opens");
    let protection = Protection { permissions_password: Some("boss".into()), changes: Changes::CommentFillSign, ..Protection::default() };
    s.apply(id, Edit::Protect(protection)).expect("protects");
    let saved = s.save_bytes(id).expect("saves");
    let restricted = s.open("restricted.pdf", None, saved.clone(), None).expect("opens without the password");
    // Refused, whether when the job is made or when it runs.
    let refused = s.optimize_job(restricted, &optimize::Settings::default(), &[]).and_then(|j| j.unembed_fonts(true).run(|_| true).map(|_| ()));
    assert_eq!(refused.err(), Some(EditError::NotPermitted("changes to the document")));
    let owner = s.open("owner.pdf", None, saved, Some("boss")).expect("opens with the password");
    let (_, report) = s.optimize_job(owner, &optimize::Settings::default(), &[]).expect("job").unembed_fonts(true).run(|_| true).expect("optimizes");
    assert!(report.unembedded_fonts > 0, "the owner can unembed");
}

#[test]
fn cancelling_before_the_font_pass_stops_ahead_of_it() {
    use pdfcraft_engine::optimizer::OptimizeStage;
    let mut s = Session::new();
    let id = s.open("fonts.pdf", None, Arc::new(fixture(true)), None).expect("opens");
    let mut seen = Vec::new();
    let r = s.optimize_job(id, &optimize::Settings::default(), &[]).expect("job").unembed_fonts(true).run(|st| {
        seen.push(st);
        false
    });
    assert_eq!(r.err(), Some(EditError::Cancelled));
    assert_eq!(seen, [OptimizeStage::Fonts], "the first check comes before the fonts are planned");
}

#[test]
fn unembedding_through_the_session_reports_the_plan_it_applied() {
    let mut s = Session::new();
    let id = s.open("fonts.pdf", None, Arc::new(fixture(true)), None).expect("opens");
    let plan = s.unembed_fonts(id, None, false).expect("unembeds");
    assert!(plan.unembedded() > 0, "{plan:?}");
    let left = s.get(id).expect("open").unembed_fonts_plan(&optimize::unembed::Request::default()).expect("plans");
    assert!(left.unembedded() < plan.unembedded(), "the edit did not change the document");
    assert!(s.undo(id).is_ok(), "the edit is one undo step");
    let again = s.get(id).expect("open").unembed_fonts_plan(&optimize::unembed::Request::default()).expect("plans");
    assert_eq!(again.unembedded(), plan.unembedded(), "undo did not bring the programs back");
}
