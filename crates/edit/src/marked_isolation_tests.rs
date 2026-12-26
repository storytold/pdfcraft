use super::*;

fn fixture(parts: &[&[u8]]) -> Document {
    let mut doc = Document::new_empty();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let streams = parts.iter().map(|data| Object::Ref(doc.add(Object::Stream(Stream::from_raw(Dict::new(), data.to_vec()))))).collect();
    let mut page = Dict::new();
    page.set(b"Type".to_vec(), Object::name("Page"));
    page.set(b"Parent".to_vec(), Object::Ref(pages));
    page.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 600.into(), 800.into()]));
    page.set(b"Contents".to_vec(), Object::Array(streams));
    let page = doc.add(page);
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    doc
}

fn placed(parts: &[&[u8]]) -> (Document, Vec<Object>) {
    let mut doc = fixture(parts);
    stamp(&mut doc, 0, "Probe", b"q Q\n".to_vec()).unwrap();
    let page = page_list(&doc).remove(0);
    let list = contents(&mut doc, &page).unwrap();
    (doc, list)
}

fn close(parts: &[&[u8]]) -> Vec<u8> {
    let (doc, list) = placed(parts);
    let object = &list[list.len() - 2];
    assert_eq!(stream_tag(&doc, object).as_deref(), Some("Wrap"));
    let bytes = stream_bytes(&doc, object).unwrap();
    assert_eq!(wrapper_role(&doc, object), Some(false));
    bytes
}

#[test]
fn closes_only_marked_operators_not_strings_names_comments_or_image_samples() {
    for tail in
        [b"/Span << /Text (BMC BDC EMC) >> DP".as_slice(), b"/BMC /EMC DP", b"% BMC BDC EMC", b"BI /W 11 /H 1 /BPC 8 /CS /G ID BMC BDC EMC EI\n"]
    {
        let mut input = b"/OC /L1 BDC\n".to_vec();
        input.extend_from_slice(tail);
        assert_eq!(close(&[&input]), b"\nEMC\nQ %PdfCraft\n", "{tail:?}");
    }
}

#[test]
fn safe_suffix_stays_outside_marked_content_across_balanced_graphics() {
    let (doc, list) = placed(&[b"q /OC /L1 BDC Q", b"50 Tz"]);
    assert_eq!(stream_bytes(&doc, &list[0]).unwrap(), WRAP_OPEN);
    assert_eq!(stream_bytes(&doc, &list[1]).unwrap(), b"q /OC /L1 BDC Q");
    assert_eq!(stream_bytes(&doc, &list[list.len() - 2]).unwrap(), b"\nEMC\nQ %PdfCraft\n");
    assert_eq!(close(&[b"q /OC /L1 BDC Q"]), b"\nEMC\nQ %PdfCraft\n");
}

#[test]
fn known_marked_depth_survives_unknown_graphics_and_tolerant_operands() {
    for (input, expected) in [
        (b"/OC /L1 BDC q".as_slice(), b"\nEMC\nQ\nQ %PdfCraft\n".as_slice()),
        (b"Q /OC /L1 BDC", b"\nEMC\nQ %PdfCraft\n"),
        (b"/OC /L1 BDC BT", b"\nEMC\nQ %PdfCraft\n"),
        (b"/OC /L1 BDC 0 0 m", b"\nEMC\nQ %PdfCraft\n"),
        (b"/OC /L1 BDC 123 BMC /Artifact BDC", b"\nEMC\nQ %PdfCraft\n"),
        (b"EMC 123 /OC /L1 BDC 123 /Artifact BMC", b"\nEMC\nEMC\nQ %PdfCraft\n"),
        (b"/OC /L1 BDC 123 EMC", b"\nQ %PdfCraft\n"),
        (b"/Span 123 BDC", b"\nEMC\nQ %PdfCraft\n"),
    ] {
        assert_eq!(close(&[input]), expected, "{input:?}");
    }
}

#[test]
fn closes_cross_stream_begins_without_closing_balanced_sequences_twice() {
    assert_eq!(close(&[b"/OC", b"/L1 BDC"]), b"\nEMC\nQ %PdfCraft\n");
    assert_eq!(close(&[b"/OC /L1 BDC", b"EMC"]), WRAP_CLOSE);
    assert_eq!(close(&[b"/OC /L1 BDC % EMC", b"EMC\n"]), b"\nEMC\nQ %PdfCraft\n");
}

#[test]
fn recognizes_only_canonical_new_closes_and_retains_legacy_closes() {
    for bytes in [WRAP_CLOSE, OLD_WRAP_CLOSE, b"\nQ\nQ %PdfCraft\n", b"\nEMC\nQ %PdfCraft\n", b"\nEMC\nEMC\nQ\nQ %PdfCraft\n"] {
        assert!(is_wrap_close(bytes), "{bytes:?}");
    }
    for bytes in [
        b"\nEMCQ %PdfCraft\n".as_slice(),
        b"\nEMC\nQQ %PdfCraft\n",
        b"\nQ\nEMC\nQ %PdfCraft\n",
        b"EMC\nQ %PdfCraft\n",
        b"\nEMC 1 w\nQ %PdfCraft\n",
        b"\nEMC\nQ %PdfCraft\nq Q",
    ] {
        assert!(!is_wrap_close(bytes), "{bytes:?}");
    }
}

#[test]
fn depth_budget_bounds_emitted_closures_and_overflow_is_refused_on_top() {
    let maximum = b"/Artifact BMC\n".repeat(ISOLATION_MAX_DEPTH);
    let mut expected = b"\nEMC".repeat(ISOLATION_MAX_DEPTH);
    expected.extend_from_slice(WRAP_CLOSE);
    assert_eq!(close(&[&maximum]), expected);
    let mut combined = maximum.clone();
    combined.extend_from_slice(&b"q\n".repeat(ISOLATION_MAX_DEPTH));
    let mut expected = b"\nEMC".repeat(ISOLATION_MAX_DEPTH);
    expected.extend_from_slice(&b"\nQ".repeat(ISOLATION_MAX_DEPTH));
    expected.extend_from_slice(WRAP_CLOSE);
    assert_eq!(close(&[&combined]), expected);
    assert!(expected.len() < 64 * 1024, "maximum generated close remains recognizable for removal");
    let mut doc = fixture(&[&combined]);
    let page = page_list(&doc).remove(0);
    let original = contents(&mut doc, &page).unwrap();
    place_tagged(&mut doc, &page, MarkKind::HeaderFooter.tag(), b"q Q\n".to_vec(), false).unwrap();
    assert_eq!(remove_marks(&mut doc, &[0], MarkKind::HeaderFooter).unwrap(), 1);
    assert_eq!(contents(&mut doc, &page).unwrap(), original, "maximum combined close can be removed without nesting wrappers");
    // Past the budget the depth is unknown, so nothing can close the page's (possibly hidden)
    // optional content before a mark on top: placing one there is refused, and the page is left
    // as it was. Behind the content stays possible.
    for suffix in [b"/Artifact BMC\n".as_slice(), b"/Artifact BMC\nEMC\n", b"/Artifact BMC\nEMC\nEMC\n"] {
        let mut over = maximum.clone();
        over.extend_from_slice(suffix);
        let mut doc = fixture(&[&over]);
        let page = page_list(&doc).remove(0);
        let original = contents(&mut doc, &page).unwrap();
        assert!(
            matches!(stamp(&mut doc, 0, "Probe", b"q Q\n".to_vec()), Err(EditError::Invalid(_))),
            "overflow cannot resume speculative depth tracking after EMC"
        );
        assert_eq!(contents(&mut doc, &page).unwrap(), original);
        place_tagged(&mut doc, &page, MarkKind::Background.tag(), b"q Q\n".to_vec(), true).unwrap();
    }
}

/// Content too large to read in full might leave a marked-content sequence (hidden optional
/// content) open, so nothing is put on top of it, and the page stays as it was.
#[test]
fn a_mark_is_refused_on_top_of_content_too_large_to_read() {
    let mut big = b"/OC /Hidden BDC\n".to_vec();
    big.extend(b"0 g\n".repeat(1_000_001));
    let mut doc = fixture(&[&big]);
    let page = page_list(&doc).remove(0).obj;
    let before = (*doc.get(page)).clone();
    assert!(matches!(stamp(&mut doc, 0, "Probe", b"q Q\n".to_vec()), Err(EditError::Invalid(m)) if m.contains("too large")));
    assert_eq!((*doc.get(page)).clone(), before);
}

/// An applied redaction's box goes on a page too large to read in full, wrapped whole as before:
/// the content under the marks is already gone, so refusing would lose the whole redaction.
#[test]
fn a_redaction_box_is_placed_on_content_too_large_to_read() {
    let mut big = b"/OC /Hidden BDC\n".to_vec();
    big.extend(b"0 g\n".repeat(1_000_001));
    let mut doc = fixture(&[&big]);
    stamp_redaction(&mut doc, 0, "Redaction", b"q Q\n".to_vec()).unwrap();
    let page = page_list(&doc).remove(0);
    let list = contents(&mut doc, &page).unwrap();
    assert_eq!(list.len(), 4, "open, content, close, box");
    assert_eq!(stream_tag(&doc, &list[0]).as_deref(), Some("Wrap"));
    assert_eq!(stream_tag(&doc, &list[3]).as_deref(), Some("Redaction"));
}

/// A PDF producer can split a page into many small streams. The final placement must honor the
/// stream-count budget even when it is called without the public command's preflight.
#[test]
fn placement_refuses_too_many_streams_without_changing_the_page() {
    let mut doc = fixture(&[b"q Q"]);
    let page = page_list(&doc).remove(0);
    let original = contents(&mut doc, &page).unwrap().remove(0);
    let streams = vec![original; place::ISOLATION_MAX_STREAMS + 1];
    doc.update_dict(page.obj, |dict| dict.set(b"Contents".to_vec(), Object::Array(streams))).unwrap();
    let before = (*doc.get(page.obj)).clone();
    assert!(
        matches!(place_tagged(&mut doc, &page, "Probe", b"q Q".to_vec(), false), Err(EditError::Invalid(message)) if message.contains("too large"))
    );
    assert_eq!((*doc.get(page.obj)).clone(), before);
}

#[test]
fn unsupported_stream_filter_is_not_classified_as_a_size_limit() {
    let doc = Document::new_empty();
    let mut dict = Dict::new();
    dict.set(b"Filter".to_vec(), Object::name("UnsupportedFilter"));
    let stream = Object::Stream(Stream::from_raw(dict, b"q Q".to_vec()));
    assert!(matches!(place::isolation(&doc, &[stream]), place::Isolation::Unreadable));
}

/// Content that does not decode may leave a hidden optional-content sequence open, so a mark is
/// refused on top of it and the page stays as it was.
#[test]
fn a_mark_is_refused_on_top_of_content_that_cannot_be_read() {
    let mut doc = fixture(&[b"/OC /Hidden BDC\n"]);
    let page = page_list(&doc).remove(0);
    let stream = contents(&mut doc, &page).unwrap().remove(0);
    let Object::Ref(r) = stream else { panic!("a stream entry") };
    let mut dict = Dict::new();
    dict.set(b"Filter".to_vec(), Object::name("UnsupportedFilter"));
    doc.set(r, Object::Stream(Stream::from_raw(dict, b"q Q".to_vec())));
    let before = (*doc.get(page.obj)).clone();
    assert!(matches!(stamp(&mut doc, 0, "Probe", b"q Q\n".to_vec()), Err(EditError::Invalid(m)) if m.contains("cannot be read")));
    assert_eq!((*doc.get(page.obj)).clone(), before);
}

/// The byte limit is inclusive: content of exactly that many decoded bytes, over two streams, is
/// not too large to read.
#[test]
fn content_at_the_isolation_byte_limit_is_read() {
    let limit = place::ISOLATION_MAX_BYTES;
    let mut doc = fixture(&[&vec![b' '; limit / 2], &vec![b' '; limit - limit / 2]]);
    let page = page_list(&doc).remove(0);
    let list = contents(&mut doc, &page).unwrap();
    assert!(matches!(place::isolation(&doc, &list), place::Isolation::Clean { .. }), "content at the inclusive byte limit must parse cleanly");
}

/// Marks refused on top of content nested past the depth budget leave the page as it was: old
/// marks are not removed and no resources are added before the refusal.
#[test]
fn a_mark_refused_on_top_changes_nothing() {
    let mut over = b"/Artifact BMC\n".repeat(ISOLATION_MAX_DEPTH);
    over.extend_from_slice(b"/Artifact BMC\n");
    let mut doc = fixture(&[&over]);
    let behind = Watermark { text: "OLD".into(), behind: true, ..Watermark::default() };
    add_watermark(&mut doc, &[0], &behind, false).unwrap();
    let page = page_list(&doc).remove(0).obj;
    let before = (*doc.get(page)).clone();
    let on_top = Watermark { text: "NEW".into(), ..Watermark::default() };
    assert!(matches!(add_watermark(&mut doc, &[0], &on_top, true), Err(EditError::Invalid(_))));
    assert_eq!((*doc.get(page)).clone(), before, "the old watermark stays");
    let hf = HeaderFooter {
        text: [String::new(), "Top".into(), String::new(), String::new(), String::new(), String::new()],
        font: added::Family::Times,
        ..HeaderFooter::default()
    };
    assert!(matches!(add_header_footer(&mut doc, &[0], &hf, true, &Context::default()), Err(EditError::Invalid(_))));
    assert_eq!((*doc.get(page)).clone(), before, "no fonts are added");
    let mut stamped = doc.clone();
    assert!(matches!(stamp(&mut stamped, 0, "Probe", b"/PCTimes 9 Tf\n".to_vec()), Err(EditError::Invalid(_))));
    assert_eq!((*stamped.get(page)).clone(), before, "no fonts are added");
}
