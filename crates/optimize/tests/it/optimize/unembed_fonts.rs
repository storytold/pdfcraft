//! Unembed fonts on documents built here: which fonts lose their programs, and that what a
//! substitute needs stays.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
use pdfcraft_optimize::OptimizeError;
use pdfcraft_optimize::unembed::{Outcome, Refusal, Request, plan, unembed};

/// A page whose resources list `fonts`, drawing a line of text in each.
fn text_page(doc: &mut Document, fonts: &[(&str, ObjRef)]) -> ObjRef {
    let pages = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).unwrap();
    let mut f = Dict::new();
    let mut content = String::new();
    for (n, r) in fonts {
        f.set(n.as_bytes().to_vec(), Object::Ref(*r));
        content.push_str(&format!("BT /{n} 12 Tf 72 700 Td (Hello) Tj ET\n"));
    }
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(f));
    let c = doc.add(Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
    let mut p = Dict::new();
    p.set(b"Type".to_vec(), Object::name("Page"));
    p.set(b"Parent".to_vec(), Object::Ref(pages));
    p.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]));
    p.set(b"Resources".to_vec(), Object::Dict(res));
    p.set(b"Contents".to_vec(), Object::Ref(c));
    let r = doc.add(Object::Dict(p));
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(r)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    r
}

/// Stand-in program bytes: nothing parses them, only their size is measured.
fn program(doc: &mut Document, len: usize) -> ObjRef {
    let data: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
    doc.add(Object::Stream(Stream::from_raw(Dict::new(), data)))
}

fn descriptor(doc: &mut Document, name: &str, flags: i64, key: &str, program: ObjRef) -> ObjRef {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("FontDescriptor"));
    d.set(b"FontName".to_vec(), Object::name(name));
    d.set(b"Flags".to_vec(), Object::Int(flags));
    d.set(b"FontBBox".to_vec(), Object::Array(vec![0.into(), (-200).into(), 1000.into(), 900.into()]));
    d.set(b"ItalicAngle".to_vec(), Object::Int(0));
    d.set(b"Ascent".to_vec(), Object::Int(900));
    d.set(b"Descent".to_vec(), Object::Int(-200));
    d.set(b"CapHeight".to_vec(), Object::Int(700));
    d.set(b"StemV".to_vec(), Object::Int(80));
    let set = doc.add(Object::Stream(Stream::from_raw(Dict::new(), vec![0xFF; 4])));
    d.set(b"CIDSet".to_vec(), Object::Ref(set));
    d.set(key.as_bytes().to_vec(), Object::Ref(program));
    doc.add(Object::Dict(d))
}

fn font(doc: &mut Document, subtype: &str, name: &str, encoding: Option<&str>, widths: bool, fd: ObjRef) -> ObjRef {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Font"));
    d.set(b"Subtype".to_vec(), Object::name(subtype));
    d.set(b"BaseFont".to_vec(), Object::name(name));
    d.set(b"FirstChar".to_vec(), Object::Int(32));
    d.set(b"LastChar".to_vec(), Object::Int(34));
    if widths {
        d.set(b"Widths".to_vec(), Object::Array(vec![250.into(), 333.into(), 408.into()]));
    }
    if let Some(e) = encoding {
        d.set(b"Encoding".to_vec(), Object::name(e));
    }
    d.set(b"FontDescriptor".to_vec(), Object::Ref(fd));
    let cmap = doc.add(Object::Stream(Stream::from_raw(Dict::new(), b"%cmap".to_vec())));
    d.set(b"ToUnicode".to_vec(), Object::Ref(cmap));
    doc.add(Object::Dict(d))
}

/// A non-symbolic WinAnsi TrueType font with a program of `len` bytes: (font, descriptor).
fn simple(doc: &mut Document, name: &str, len: usize) -> (ObjRef, ObjRef) {
    let p = program(doc, len);
    let fd = descriptor(doc, name, 32, "FontFile2", p);
    (font(doc, "TrueType", name, Some("WinAnsiEncoding"), true, fd), fd)
}

fn saved(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

fn dict(doc: &Document, r: ObjRef) -> Dict {
    doc.get(r).as_dict().unwrap().clone()
}

#[test]
fn a_standard_encoded_font_loses_its_program_and_keeps_its_metrics() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "ABCDEF+Serifish", 40_000);
    text_page(&mut doc, &[("F1", f)]);
    let before = saved(&doc).len();
    let report = unembed(&mut doc, &Request::default()).unwrap();
    assert_eq!(report.unembedded(), 1);
    let after = saved(&doc);
    assert!(after.len() + 30_000 < before, "the program stays in the saved file: {before} -> {}", after.len());
    assert!(report.bytes_freed >= 40_000, "freed {} of a 40,000-byte program", report.bytes_freed);
    assert!(Document::open(Arc::new(after)).is_ok(), "the saved file does not open");
    let (font, desc) = (dict(&doc, f), dict(&doc, fd));
    assert!(!desc.contains(b"FontFile2") && !desc.contains(b"CIDSet"), "the program or its glyph set stays");
    assert_eq!(font.name(b"BaseFont"), desc.name(b"FontName"), "BaseFont and FontName no longer match");
    assert_eq!(font.name(b"BaseFont"), Some(&b"Serifish"[..]), "the subset tag stays on the name");
    for key in [&b"Widths"[..], b"ToUnicode", b"Encoding", b"FirstChar"] {
        assert!(font.contains(key), "unembedding dropped {}", String::from_utf8_lossy(key));
    }
    assert!(desc.contains(b"Ascent") && desc.contains(b"FontBBox"), "the substitute's metrics are gone");
}

#[test]
fn fonts_a_substitute_cannot_stand_in_for_keep_their_programs() {
    let mut doc = Document::new_empty();
    let cases = [
        ("Type3", 32, Some("WinAnsiEncoding"), true, Outcome::Refused(Refusal::Type3)),
        ("Type0", 32, None, true, Outcome::Refused(Refusal::Composite)),
        ("TrueType", 4, None, true, Outcome::Refused(Refusal::SymbolicEncoding)),
        ("Type1", 32, Some("WinAnsiEncoding"), false, Outcome::Refused(Refusal::NoWidths)),
        // A symbolic TrueType font draws through its program's cmap whatever its /Encoding says.
        ("TrueType", 4, Some("WinAnsiEncoding"), true, Outcome::Refused(Refusal::SymbolicTrueType)),
        // A Type 1 font without an /Encoding uses its program's built-in encoding.
        ("Type1", 32, None, true, Outcome::Refused(Refusal::ImplicitBaseEncoding)),
        ("Type1", 4, Some("WinAnsiEncoding"), true, Outcome::Unembed),
        // Without an /Encoding a TrueType font reads its program's cmap too, and accented text maps differently.
        ("TrueType", 32, None, true, Outcome::Refused(Refusal::ImplicitBaseEncoding)),
        // A TrueType descriptor that doesn't say non-symbolic is read as symbolic.
        ("TrueType", 0, Some("WinAnsiEncoding"), true, Outcome::Refused(Refusal::SymbolicTrueType)),
        // A substitute lacks most MacExpert glyphs.
        ("Type1", 32, Some("MacExpertEncoding"), true, Outcome::Refused(Refusal::ImplicitBaseEncoding)),
    ];
    let mut fonts = Vec::new();
    for (i, (subtype, flags, encoding, widths, want)) in cases.into_iter().enumerate() {
        let p = program(&mut doc, 1000);
        let fd = descriptor(&mut doc, &format!("Font{i}"), flags, "FontFile2", p);
        fonts.push((format!("F{i}"), font(&mut doc, subtype, &format!("Font{i}"), encoding, widths, fd), fd, want));
    }
    let named: Vec<(&str, ObjRef)> = fonts.iter().map(|(n, f, _, _)| (n.as_str(), *f)).collect();
    text_page(&mut doc, &named);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    for (name, f, fd, want) in &fonts {
        let got = report.fonts.iter().find(|p| p.font == Some(*f)).map(|p| p.outcome);
        assert_eq!(got, Some(*want), "{name}");
        assert_eq!(dict(&doc, *fd).contains(b"FontFile2"), *want != Outcome::Unembed, "{name}");
    }
}

#[test]
fn a_descriptor_shared_with_a_font_that_stays_blocks_both() {
    let mut doc = Document::new_empty();
    let p = program(&mut doc, 1000);
    let fd = descriptor(&mut doc, "Shared", 32, "FontFile", p);
    let a = font(&mut doc, "Type1", "Shared", Some("WinAnsiEncoding"), true, fd);
    let b = font(&mut doc, "Type1", "SharedToo", Some("WinAnsiEncoding"), true, fd);
    text_page(&mut doc, &[("A", a), ("B", b)]);
    let one = Request { fonts: Some(vec!["Shared".into()]), keep_subset_tag: false };
    let report = unembed(&mut doc, &one).unwrap();
    assert_eq!(report.unembedded(), 0);
    assert!(report.fonts.iter().any(|f| f.font == Some(a) && f.outcome == Outcome::Refused(Refusal::DescriptorShared)));
    assert!(dict(&doc, fd).contains(b"FontFile"), "a font that was not asked for lost its program");
    let both = Request { fonts: Some(vec!["Shared".into(), "SharedToo".into()]), keep_subset_tag: false };
    assert_eq!(unembed(&mut doc, &both).unwrap().unembedded(), 2);
    assert!(!dict(&doc, fd).contains(b"FontFile"));
}

#[test]
fn a_program_another_font_still_uses_is_not_counted_as_freed() {
    let mut doc = Document::new_empty();
    let p = program(&mut doc, 5000);
    let fd1 = descriptor(&mut doc, "One", 32, "FontFile2", p);
    let fd2 = descriptor(&mut doc, "Two", 4, "FontFile2", p);
    let one = font(&mut doc, "TrueType", "One", Some("WinAnsiEncoding"), true, fd1);
    let two = font(&mut doc, "TrueType", "Two", None, true, fd2);
    text_page(&mut doc, &[("A", one), ("B", two)]);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    let first = report.fonts.iter().find(|f| f.font == Some(one)).unwrap();
    assert_eq!(first.outcome, Outcome::Unembed);
    assert!(!first.freed && report.bytes_freed == 0, "a program the symbolic font still draws with was counted as freed");
    assert!(dict(&doc, fd2).contains(b"FontFile2"));
}

#[test]
fn a_program_another_entry_of_its_descriptor_still_refers_to_is_not_counted_as_freed() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "Kept", 5000);
    let p = dict(&doc, fd).reference(b"FontFile2").unwrap();
    doc.update_dict(fd, |d| d.set(b"PrivateProgram".to_vec(), Object::Ref(p))).unwrap();
    text_page(&mut doc, &[("F1", f)]);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    assert_eq!(report.unembedded(), 1);
    assert!(!report.fonts[0].freed && report.bytes_freed == 0, "a program /PrivateProgram still refers to was counted as freed");
}

#[test]
fn a_plan_changes_nothing_and_reports_names_no_font_has() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "QWERTY+Sansish", 2000);
    text_page(&mut doc, &[("F1", f)]);
    let before = saved(&doc);
    let request = Request { fonts: Some(vec!["Sansish".into(), "Missing".into()]), keep_subset_tag: true };
    let preview = plan(&doc, &request);
    assert_eq!(saved(&doc), before, "planning changed the document");
    assert_eq!(preview.unmatched, vec!["Missing".to_string()]);
    let done = unembed(&mut doc, &request).unwrap();
    assert!(done.unembedded() > 0 && done.unembedded() == preview.unembedded());
    assert_eq!(dict(&doc, f).name(b"BaseFont"), dict(&doc, fd).name(b"FontName"));
    assert_eq!(dict(&doc, f).name(b"BaseFont"), Some(&b"QWERTY+Sansish"[..]), "keep_subset_tag took the tag off");
}

#[test]
fn a_font_written_directly_in_the_resources_is_refused_not_lost() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "Direct", 2000);
    let page = text_page(&mut doc, &[("F1", f)]);
    let inline = dict(&doc, f);
    doc.update_dict(page, |d| {
        let mut fonts = Dict::new();
        fonts.set(b"F1".to_vec(), Object::Dict(inline));
        let mut res = Dict::new();
        res.set(b"Font".to_vec(), Object::Dict(fonts));
        d.set(b"Resources".to_vec(), Object::Dict(res));
    })
    .unwrap();
    let report = unembed(&mut doc, &Request::default()).unwrap();
    assert_eq!(report.unembedded(), 0);
    assert!(report.fonts.iter().any(|p| p.font.is_none() && p.outcome == Outcome::Refused(Refusal::FontNotIndirect)));
    assert!(dict(&doc, fd).contains(b"FontFile2"));
}

/// A font refused once its program has been measured, and a font written directly in the
/// resources, still report the size of the program they keep, as an unembedded font does.
#[test]
fn a_refused_font_with_a_program_reports_its_size() {
    let mut doc = Document::new_empty();
    let (kept, _) = simple(&mut doc, "Kept", 3000);
    let p = program(&mut doc, 3000);
    let fd = descriptor(&mut doc, "NoWidths", 32, "FontFile2", p);
    let no_widths = font(&mut doc, "TrueType", "NoWidths", Some("WinAnsiEncoding"), false, fd);
    let (direct, _) = simple(&mut doc, "Direct", 3000);
    let page = text_page(&mut doc, &[("F1", kept), ("F2", no_widths)]);
    let inline = dict(&doc, direct);
    doc.update_dict(page, |d| {
        let res = d.get(b"Resources").and_then(Object::as_dict).cloned();
        let mut res = res.unwrap_or_default();
        let mut fonts = res.get(b"Font").and_then(Object::as_dict).cloned().unwrap_or_default();
        fonts.set(b"F3".to_vec(), Object::Dict(inline));
        res.set(b"Font".to_vec(), Object::Dict(fonts));
        d.set(b"Resources".to_vec(), Object::Dict(res));
    })
    .unwrap();
    let report = plan(&doc, &Request::default());
    let size =
        |pick: &dyn Fn(&pdfcraft_optimize::unembed::FontPlan) -> bool| report.fonts.iter().find(|f| pick(f)).map(|f| (f.outcome, f.program_bytes));
    let (outcome, unembedded) = size(&|f| f.font == Some(kept)).unwrap();
    assert_eq!(outcome, Outcome::Unembed);
    assert!(unembedded > 0);
    assert_eq!(size(&|f| f.font == Some(no_widths)), Some((Outcome::Refused(Refusal::NoWidths), unembedded)));
    assert_eq!(size(&|f| f.font.is_none()), Some((Outcome::Refused(Refusal::FontNotIndirect), unembedded)));
}

/// A font whose `/Encoding` is a dictionary with this `/BaseEncoding` and `/Differences`.
fn differenced(doc: &mut Document, name: &str, flags: i64, base: Option<&str>, names: &[&str]) -> (ObjRef, ObjRef) {
    let p = program(doc, 1000);
    let fd = descriptor(doc, name, flags, "FontFile", p);
    let f = font(doc, "Type1", name, None, true, fd);
    let mut enc = Dict::new();
    if let Some(b) = base {
        enc.set(b"BaseEncoding".to_vec(), Object::name(b));
    }
    let mut diffs = vec![Object::Int(32)];
    diffs.extend(names.iter().map(|n| Object::name(n)));
    enc.set(b"Differences".to_vec(), Object::Array(diffs));
    doc.update_dict(f, |d| d.set(b"Encoding".to_vec(), Object::Dict(enc))).unwrap();
    (f, fd)
}

#[test]
fn differences_naming_glyphs_outside_the_latin_set_keep_the_program() {
    let mut doc = Document::new_empty();
    let made = [
        ("F0", differenced(&mut doc, "Coded", 32, None, &["g0024", "g0025", "g0026"]), Outcome::Refused(Refusal::NonstandardGlyphNames)),
        (
            "F1",
            differenced(&mut doc, "CodedSym", 4, Some("WinAnsiEncoding"), &["space", "c033", "quotedbl"]),
            Outcome::Refused(Refusal::NonstandardGlyphNames),
        ),
        ("F2", differenced(&mut doc, "Latin", 32, Some("WinAnsiEncoding"), &["space", "Euro", "Aring"]), Outcome::Unembed),
        // Without a /BaseEncoding the codes start from the program's own encoding.
        ("F3", differenced(&mut doc, "LatinNoBase", 32, None, &["bullet", "fi", "Lslash"]), Outcome::Refused(Refusal::ImplicitBaseEncoding)),
    ];
    let named: Vec<(&str, ObjRef)> = made.iter().map(|(n, (f, _), _)| (*n, *f)).collect();
    text_page(&mut doc, &named);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    for (name, (f, fd), want) in &made {
        let got = report.fonts.iter().find(|p| p.font == Some(*f)).map(|p| p.outcome);
        assert_eq!(got, Some(*want), "{name}");
        assert_eq!(dict(&doc, *fd).contains(b"FontFile"), *want != Outcome::Unembed, "{name}");
    }
}

/// A program that doesn't decode stays: nothing shows a substitute could replace it.
#[test]
fn a_program_that_does_not_decode_keeps_its_place() {
    let mut doc = Document::new_empty();
    let mut sd = Dict::new();
    sd.set(b"Filter".to_vec(), Object::name("NoSuchDecode"));
    let p = doc.add(Object::Stream(Stream::from_raw(sd, b"program bytes behind a filter nothing reads".to_vec())));
    let fd = descriptor(&mut doc, "Broken", 32, "FontFile2", p);
    let f = font(&mut doc, "TrueType", "Broken", Some("WinAnsiEncoding"), true, fd);
    text_page(&mut doc, &[("F0", f)]);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    let got = report.fonts.iter().find(|r| r.font == Some(f)).map(|r| r.outcome);
    assert_eq!(got, Some(Outcome::Refused(Refusal::ProgramUnreadable)));
    assert!(dict(&doc, fd).contains(b"FontFile2"));
}

/// A composite font is refused before its program is looked at, but still reports the size of
/// the program its descendant font keeps, and none when it has no descendant.
#[test]
fn a_composite_font_reports_its_descendant_program_size() {
    let mut doc = Document::new_empty();
    let (kept, _) = simple(&mut doc, "Kept", 3000);
    let p = program(&mut doc, 3000);
    let fd = descriptor(&mut doc, "Cid", 4, "FontFile2", p);
    let mut cid = Dict::new();
    cid.set(b"Type".to_vec(), Object::name("Font"));
    cid.set(b"Subtype".to_vec(), Object::name("CIDFontType2"));
    cid.set(b"BaseFont".to_vec(), Object::name("Cid"));
    cid.set(b"FontDescriptor".to_vec(), Object::Ref(fd));
    let cid = doc.add(Object::Dict(cid));
    let mut t0 = Dict::new();
    t0.set(b"Type".to_vec(), Object::name("Font"));
    t0.set(b"Subtype".to_vec(), Object::name("Type0"));
    t0.set(b"BaseFont".to_vec(), Object::name("Cid"));
    t0.set(b"Encoding".to_vec(), Object::name("Identity-H"));
    t0.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Ref(cid)]));
    let mut stray = t0.clone();
    stray.set(b"DescendantFonts".to_vec(), Object::Array(vec![]));
    stray.set(b"FontDescriptor".to_vec(), Object::Ref(fd));
    let t0 = doc.add(Object::Dict(t0));
    let stray = doc.add(Object::Dict(stray));
    text_page(&mut doc, &[("F1", kept), ("F2", t0), ("F3", stray)]);
    let report = plan(&doc, &Request::default());
    let size = |r: ObjRef| report.fonts.iter().find(|f| f.font == Some(r)).map(|f| (f.outcome, f.program_bytes));
    let (_, unembedded) = size(kept).unwrap();
    assert!(unembedded > 0);
    assert_eq!(size(t0), Some((Outcome::Refused(Refusal::Composite), unembedded)));
    // A Type0 font's program is only reached through its descendant.
    assert_eq!(size(stray), Some((Outcome::Refused(Refusal::Composite), 0)));
}

#[test]
fn a_subset_tag_comes_off_a_name_that_is_not_utf8_without_damaging_the_rest() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "Plain", 2000);
    let raw = [b"ABCDEF+".as_slice(), &[0xCB, 0xCE, 0xCC, 0xE5]].concat();
    for r in [f, fd] {
        let key: &[u8] = if r == f { b"BaseFont" } else { b"FontName" };
        doc.update_dict(r, |d| d.set(key.to_vec(), Object::Name(raw.clone()))).unwrap();
    }
    text_page(&mut doc, &[("F1", f)]);
    assert_eq!(unembed(&mut doc, &Request::default()).unwrap().unembedded(), 1);
    for (r, key) in [(f, &b"BaseFont"[..]), (fd, b"FontName")] {
        assert_eq!(dict(&doc, r).name(key), Some(&raw[7..]), "the name's own bytes changed");
    }
}

/// A simple font whose `/BaseFont` and `/FontName` are `name`, bytes that need not be text.
fn simple_named(doc: &mut Document, name: &[u8], len: usize) -> (ObjRef, ObjRef) {
    let (f, fd) = simple(doc, "Placeholder", len);
    doc.update_dict(f, |d| d.set(b"BaseFont".to_vec(), Object::Name(name.to_vec()))).unwrap();
    doc.update_dict(fd, |d| d.set(b"FontName".to_vec(), Object::Name(name.to_vec()))).unwrap();
    (f, fd)
}

/// Two fonts whose names differ in one byte that is not UTF-8 read as the same text. Naming that
/// text must not unembed either, however the request is made, and nothing is changed. A name that
/// fits one font only still selects it.
#[test]
fn a_name_two_fonts_share_as_text_changes_neither_font() {
    let mut doc = Document::new_empty();
    let (a, fa) = simple_named(&mut doc, b"Foo\xFF", 2000);
    let (b, fb) = simple_named(&mut doc, b"Foo\xFE", 2000);
    let (c, fc) = simple_named(&mut doc, b"Bar\xFF", 2000);
    text_page(&mut doc, &[("F1", a), ("F2", b), ("F3", c)]);
    let before = saved(&doc);
    let both = Request { fonts: Some(vec![String::from_utf8_lossy(b"Foo\xFF").into_owned()]), keep_subset_tag: false };
    let preview = plan(&doc, &both);
    assert_eq!(preview.ambiguous, vec!["Foo\u{FFFD}".to_string()]);
    assert!(!preview.applicable());
    assert_eq!((preview.unembedded(), preview.bytes_freed), (0, 0), "a refused selection reports an effect");
    assert_eq!(preview.candidates(), 2);
    assert!(preview.candidate_bytes_freed > 0);
    assert!(matches!(unembed(&mut doc, &both), Err(OptimizeError::AmbiguousFontName(n)) if n == "Foo\u{FFFD}"));
    assert_eq!(saved(&doc), before, "a refused selection changed the document");
    assert!(dict(&doc, fa).contains(b"FontFile2") && dict(&doc, fb).contains(b"FontFile2"));

    let (da, db) = (dict(&doc, a), dict(&doc, b));
    let (dfa, dfb) = (dict(&doc, fa), dict(&doc, fb));
    let one = Request { fonts: Some(vec!["Bar\u{FFFD}".into()]), keep_subset_tag: false };
    assert!(plan(&doc, &one).ambiguous.is_empty());
    assert_eq!(unembed(&mut doc, &one).unwrap().unembedded(), 1);
    assert!(!dict(&doc, fc).contains(b"FontFile2"));
    assert!(dict(&doc, fa).contains(b"FontFile2") && dict(&doc, fb).contains(b"FontFile2"), "the unselected fonts lost their programs");
    assert!(dict(&doc, a) == da && dict(&doc, b) == db && dict(&doc, fa) == dfa && dict(&doc, fb) == dfb, "an unselected font changed");
}

/// The same name on two subset copies of one font is one font, not an ambiguity.
#[test]
fn one_name_on_two_subsets_of_a_font_still_selects_both() {
    let mut doc = Document::new_empty();
    let (a, _) = simple_named(&mut doc, b"ABCDEF+Sansish", 2000);
    let (b, _) = simple_named(&mut doc, b"GHIJKL+Sansish", 2000);
    text_page(&mut doc, &[("F1", a), ("F2", b)]);
    let request = Request { fonts: Some(vec!["Sansish".into()]), keep_subset_tag: false };
    assert!(plan(&doc, &request).ambiguous.is_empty());
    assert_eq!(unembed(&mut doc, &request).unwrap().unembedded(), 2);
}

/// A name that isn't UTF-8 (a Latin-1 byte after the tag) loses its tag and nothing else.
#[test]
fn a_subset_tag_comes_off_a_name_that_is_not_utf8_latin1_without_damaging_the_rest() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "ABCDEF+Placeholder", 2000);
    let tagged = b"ABCDEF+Caf\xE9".to_vec();
    doc.update_dict(f, |d| d.set(b"BaseFont".to_vec(), Object::Name(tagged.clone()))).unwrap();
    doc.update_dict(fd, |d| d.set(b"FontName".to_vec(), Object::Name(tagged.clone()))).unwrap();
    text_page(&mut doc, &[("F1", f)]);
    assert_eq!(unembed(&mut doc, &Request::default()).unwrap().unembedded(), 1);
    assert_eq!(dict(&doc, f).name(b"BaseFont"), Some(&b"Caf\xE9"[..]));
    assert_eq!(dict(&doc, fd).name(b"FontName"), Some(&b"Caf\xE9"[..]));
}

/// A /Differences that isn't an array of codes and glyph names is malformed, which is not the same
/// as naming a glyph outside the Latin set.
#[test]
fn a_malformed_differences_keeps_the_program_with_its_own_reason() {
    let mut doc = Document::new_empty();
    let n = Object::name;
    let broken: [(&str, Object); 6] = [
        ("NotAnArray", Object::Int(7)),
        ("OddEntry", Object::Array(vec![Object::Int(32), n("space"), Object::Real(1.5)])),
        ("NameFirst", Object::Array(vec![n("A")])),
        ("NegativeCode", Object::Array(vec![Object::Int(-1), n("A")])),
        ("CodeTooBig", Object::Array(vec![Object::Int(256), n("A")])),
        ("RunsPast255", Object::Array(vec![Object::Int(255), n("A"), n("B")])),
    ];
    let mut fonts = Vec::new();
    for (name, differences) in broken {
        let (f, fd) = simple(&mut doc, name, 1000);
        let mut enc = Dict::new();
        enc.set(b"BaseEncoding".to_vec(), Object::name("WinAnsiEncoding"));
        enc.set(b"Differences".to_vec(), differences);
        doc.update_dict(f, |d| d.set(b"Encoding".to_vec(), Object::Dict(enc))).unwrap();
        fonts.push((name, f, fd));
    }
    let named: Vec<(&str, ObjRef)> = fonts.iter().map(|(n, f, _)| (*n, *f)).collect();
    text_page(&mut doc, &named);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    for (name, f, fd) in &fonts {
        let got = report.fonts.iter().find(|p| p.font == Some(*f)).map(|p| p.outcome);
        assert_eq!(got, Some(Outcome::Refused(Refusal::MalformedDifferences)), "{name}");
        assert!(dict(&doc, *fd).contains(b"FontFile2"), "{name}");
    }
}

/// A descriptor with two program keys, which unembedding removes both of: both are looked at and
/// both are counted.
#[test]
fn every_program_key_of_a_descriptor_is_checked_and_counted() {
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "Twice", 3000);
    let second = program(&mut doc, 5000);
    doc.update_dict(fd, |d| d.set(b"FontFile3".to_vec(), Object::Ref(second))).unwrap();
    text_page(&mut doc, &[("F1", f)]);
    let kept = plan(&doc, &Request::default());
    assert!(kept.fonts[0].program_bytes >= 8000, "{}", kept.fonts[0].program_bytes);
    let done = unembed(&mut doc, &Request::default()).unwrap();
    assert!(done.bytes_freed >= 8000, "the second program was dropped without being counted: {}", done.bytes_freed);
    assert!(!dict(&doc, fd).contains(b"FontFile2") && !dict(&doc, fd).contains(b"FontFile3"));

    // The second program can't be read, so the font keeps both.
    let mut doc = Document::new_empty();
    let (f, fd) = simple(&mut doc, "Twice", 3000);
    let mut sd = Dict::new();
    sd.set(b"Filter".to_vec(), Object::name("NoSuchDecode"));
    let odd = doc.add(Object::Stream(Stream::from_raw(sd, b"behind a filter nothing reads".to_vec())));
    doc.update_dict(fd, |d| d.set(b"FontFile3".to_vec(), Object::Ref(odd))).unwrap();
    text_page(&mut doc, &[("F1", f)]);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    assert_eq!(report.fonts[0].outcome, Outcome::Refused(Refusal::ProgramUnreadable));
    assert!(dict(&doc, fd).contains(b"FontFile2") && dict(&doc, fd).contains(b"FontFile3"));
}

/// A program that stops short is damaged, not just short: a substitute isn't shown to replace it.
#[test]
fn a_truncated_program_keeps_its_place() {
    let mut doc = Document::new_empty();
    let noise: Vec<u8> = (0..4000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let whole = Stream::flate(Dict::new(), &noise);
    let cut = whole.raw[..whole.raw.len() / 2].to_vec();
    let p = doc.add(Object::Stream(Stream::from_raw(whole.dict.clone(), cut)));
    let fd = descriptor(&mut doc, "Cut", 32, "FontFile2", p);
    let f = font(&mut doc, "TrueType", "Cut", Some("WinAnsiEncoding"), true, fd);
    text_page(&mut doc, &[("F0", f)]);
    let report = unembed(&mut doc, &Request::default()).unwrap();
    assert_eq!(report.fonts[0].outcome, Outcome::Refused(Refusal::ProgramUnreadable));
    assert!(dict(&doc, fd).contains(b"FontFile2"));
}

/// A font refused for its type, or for a descriptor written in the font, still has its program,
/// and says how big it is.
#[test]
fn a_font_refused_before_its_program_is_read_still_reports_its_size() {
    let mut doc = Document::new_empty();
    let (kept, _) = simple(&mut doc, "Kept", 3000);
    let (odd, _) = simple(&mut doc, "Odd", 3000);
    doc.update_dict(odd, |d| d.set(b"Subtype".to_vec(), Object::name("Type9"))).unwrap();
    let (inline, fd) = simple(&mut doc, "Inline", 3000);
    let written = dict(&doc, fd);
    doc.update_dict(inline, |d| d.set(b"FontDescriptor".to_vec(), Object::Dict(written))).unwrap();
    text_page(&mut doc, &[("F1", kept), ("F2", odd), ("F3", inline)]);
    let report = plan(&doc, &Request::default());
    let size = |r: ObjRef| report.fonts.iter().find(|f| f.font == Some(r)).map(|f| (f.outcome, f.program_bytes));
    let (_, unembedded) = size(kept).unwrap();
    assert!(unembedded > 0);
    assert_eq!(size(odd), Some((Outcome::Refused(Refusal::UnknownSubtype), unembedded)));
    assert_eq!(size(inline), Some((Outcome::Refused(Refusal::DescriptorNotIndirect), unembedded)));
}
