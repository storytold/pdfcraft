use super::*;

/// A print-ready PDF of `sizes.len()` pages, each of its (width, height) in points.
fn pdf(sizes: &[(u32, u32)]) -> Vec<u8> {
    let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string()];
    let kids: Vec<String> = (0..sizes.len()).map(|i| format!("{} 0 R", 3 + i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), sizes.len()));
    objs.extend(sizes.iter().map(|(w, h)| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] >>")));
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
    out
}

fn job(duplex: Option<Duplex>, copies: u32) -> Job {
    Job { printer: Some("ZZ-TEST".into()), copies, duplex, title: "Untitled".into(), ..Job::default() }
}

/// Flip-edge regressions start here: a short-edge job must not be recorded as long-edge, or the
/// other way round, and the job's other choices reach the recording as asked.
#[test]
fn each_flip_edge_is_recorded_as_asked() {
    let bytes = pdf(&[(612, 792), (612, 792), (792, 612)]);
    let recorder = Recorder::new();
    let short = record(&bytes, &job(Some(Duplex::ShortEdge), 2), &recorder).unwrap();
    let long = record(&bytes, &job(Some(Duplex::LongEdge), 1), &recorder).unwrap();
    let one = record(&bytes, &job(Some(Duplex::Off), 1), &recorder).unwrap();
    assert_eq!(short.settings.sides, Sides::ShortEdge);
    assert_eq!(long.settings.sides, Sides::LongEdge);
    assert_eq!(one.settings.sides, Sides::OneSided);
    assert!(short.settings.copies > long.settings.copies, "copies reach the recording");
    assert!(short.settings.printer_chosen);
    assert_eq!(recorder.recordings().len(), 3, "every job is kept on the recorder");
    let Pages::Read(pages) = &short.pages else { panic!("the pages are read: {:?}", short.pages) };
    assert!(pages[2].width_pt > pages[2].height_pt && pages[0].width_pt < pages[0].height_pt, "mixed orientation is kept per page");
}

/// A full recorder refuses the job, and says so, rather than reporting a job it didn't keep.
#[test]
fn a_full_recorder_refuses_the_job_and_keeps_what_it_had() {
    let bytes = pdf(&[(100, 100)]);
    let recorder = Recorder::new();
    let mut refused = None;
    for n in 0..300 {
        if let Err(error) = record(&bytes, &job(None, 1), &recorder) {
            refused = Some((n, error));
            break;
        }
    }
    let (n, error) = refused.expect("the recorder fills up");
    assert_eq!(recorder.recordings().len(), n, "nothing more is kept once it refuses");
    assert!(error.to_string().contains("nothing was recorded"), "{error}");
}

/// An unreadable PDF is still kept, with no pages or sheet plan guessed for it.
#[test]
fn an_unreadable_pdf_is_still_recorded_with_its_pages_unread() {
    let recorder = Recorder::new();
    let kept = record(b"not a PDF", &job(Some(Duplex::LongEdge), 1), &recorder).unwrap();
    assert!(matches!(kept.pages, Pages::Unread(_)));
    assert!(matches!(kept.sheets, SheetPlan::Unknown(_)), "no sheet plan is guessed for pages it couldn't read");
    assert_eq!(kept.what, SUBMITTED_ONLY);
}
