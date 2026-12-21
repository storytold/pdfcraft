use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use super::super::{inspect, overprint_finding, overprint_line};
use super::*;

fn dict(entries: &[(&str, Object)]) -> Dict {
    let mut d = Dict::new();
    for (k, v) in entries {
        d.set(k.as_bytes().to_vec(), v.clone());
    }
    d
}

fn gstate(op: bool) -> Object {
    Object::Dict(dict(&[("Type", Object::name("ExtGState")), ("OP", Object::Bool(op)), ("op", Object::Bool(op))]))
}

/// An `/ExtGState` resource category holding `Over`, which turns overprint on.
fn over() -> Object {
    Object::Dict(dict(&[("Over", gstate(true))]))
}

fn stream(doc: &mut Document, d: Dict, content: &str) -> ObjRef {
    doc.add(Object::Stream(Stream::from_raw(d, content.as_bytes().to_vec())))
}

fn form(doc: &mut Document, resources: Dict, content: &str) -> ObjRef {
    let bbox = Object::Array(vec![0.into(), 0.into(), 100.into(), 100.into()]);
    let d = dict(&[("Subtype", Object::name("Form")), ("BBox", bbox), ("Resources", Object::Dict(resources))]);
    stream(doc, d, content)
}

fn add_page(doc: &mut Document, resources: Dict, content: &str) -> ObjRef {
    let pages = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).unwrap();
    let contents = stream(doc, Dict::new(), content);
    let media = Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]);
    let p = dict(&[
        ("Type", Object::name("Page")),
        ("Parent", Object::Ref(pages)),
        ("MediaBox", media),
        ("Resources", Object::Dict(resources)),
        ("Contents", Object::Ref(contents)),
    ]);
    let r = doc.add(Object::Dict(p));
    doc.update_dict(pages, |d| {
        let mut kids = d.get(b"Kids").and_then(|k| k.as_array().cloned()).unwrap_or_default();
        kids.push(Object::Ref(r));
        d.set(b"Count".to_vec(), Object::Int(kids.len() as i64));
        d.set(b"Kids".to_vec(), Object::Array(kids));
    })
    .unwrap();
    r
}

/// A Type 3 font whose glyphs `glyphs` are codes `a`, `b`, ... in order.
fn type3(doc: &mut Document, glyphs: &[(&str, ObjRef)], resources: Option<Dict>) -> ObjRef {
    let mut names = vec![Object::Int(97)];
    names.extend(glyphs.iter().map(|(n, _)| Object::name(n)));
    let encoding = dict(&[("Type", Object::name("Encoding")), ("Differences", Object::Array(names))]);
    let procs = glyphs.iter().map(|(n, g)| (*n, Object::Ref(*g))).collect::<Vec<_>>();
    let mut font = dict(&[("Subtype", Object::name("Type3")), ("CharProcs", Object::Dict(dict(&procs))), ("Encoding", Object::Dict(encoding))]);
    if let Some(r) = resources {
        font.set(b"Resources".to_vec(), Object::Dict(r));
    }
    doc.add(Object::Dict(font))
}

fn walk(doc: &Document) -> Overprint {
    overprint_use(doc, &pdfcraft_model::pages(doc))
}

fn not_checked(text: &str) -> String {
    text.lines().find(|l| l.starts_with("Not checked")).unwrap().to_string()
}

#[test]
fn overprint_in_a_form_xobject_is_found_on_the_page_that_draws_it() {
    let mut doc = Document::new_empty();
    add_page(&mut doc, Dict::new(), "0 0 10 10 re f");
    let f = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs 0 0 5 5 re f");
    add_page(&mut doc, dict(&[("XObject", Object::Dict(dict(&[("F", Object::Ref(f))])))]), "/F Do");

    let report = inspect(&doc);
    assert_eq!(report.overprint.page, Some(2), "{:?}", report.overprint);
    assert_eq!(report.overprint.object, Some(f.to_string()));
    assert!(report.findings.iter().any(|x| x.id == "overprint" && x.page == Some(2)), "{:?}", report.findings);
    assert!(!not_checked(&report.text()).contains("overprint"), "{}", report.text());
}

#[test]
fn a_false_or_uninvoked_graphics_state_asks_for_nothing() {
    let mut doc = Document::new_empty();
    // `On` is listed in the page and in a form the page holds, but no drawn `gs` names it.
    let states = || Object::Dict(dict(&[("Off", gstate(false)), ("On", gstate(true))]));
    let f = form(&mut doc, dict(&[("ExtGState", states())]), "/On gs");
    let resources = dict(&[("ExtGState", states()), ("XObject", Object::Dict(dict(&[("F", Object::Ref(f))])))]);
    let p = add_page(&mut doc, resources, "/Off gs 0 0 10 10 re f");

    let report = inspect(&doc);
    assert!(!report.overprint.asks() && report.overprint.proven(), "{:?}", report.overprint);
    assert!(!report.findings.iter().any(|x| x.id == "overprint"), "{:?}", report.findings);
    assert!(!not_checked(&report.text()).contains("overprint"), "{}", report.text());

    // The same page, drawing the form: now it asks.
    let contents = doc.get(p).as_dict().and_then(|d| d.reference(b"Contents")).unwrap();
    doc.set(contents, Object::Stream(Stream::from_raw(Dict::new(), b"/Off gs /F Do".to_vec())));
    assert!(walk(&doc).asks());
}

#[test]
fn a_walk_cut_short_is_not_proven() {
    let mut doc = Document::new_empty();
    add_page(&mut doc, dict(&[("ExtGState", over())]), "0 0 10 10 re f 0 0 5 5 re f /Over gs");
    let pages = pdfcraft_model::pages(&doc);

    let short = overprint_use_within(&doc, &pages, Limits { operators: 2, ..Limits::DOCUMENT });
    assert!(!short.asks() && !short.proven() && !short.unwalked.is_empty(), "{short:?}");
    assert!(overprint_finding(&short).is_some_and(|x| x.page.is_none() && x.message.contains("isn't proven")));
    assert!(overprint_line(&short).contains("not proven"));
    assert!(overprint_use(&doc, &pages).asks());
}

#[test]
fn requests_in_patterns_glyphs_masks_and_appearances_are_found() {
    let mut cases: Vec<(&str, Document)> = Vec::new();

    let mut doc = Document::new_empty();
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
    add_page(&mut doc, dict(&[("Pattern", Object::Dict(dict(&[("T", Object::Ref(tile))])))]), "/Pattern cs /T scn 0 0 9 9 re f");
    cases.push(("tiling pattern", doc));

    let mut doc = Document::new_empty();
    let shading = doc.add(Object::Dict(dict(&[("PatternType", Object::Int(2)), ("ExtGState", gstate(true))])));
    add_page(&mut doc, dict(&[("Pattern", Object::Dict(dict(&[("S", Object::Ref(shading))])))]), "/Pattern cs /S scn 0 0 9 9 re f");
    cases.push(("shading pattern", doc));

    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let font = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
    add_page(&mut doc, dict(&[("Font", Object::Dict(dict(&[("T3", Object::Ref(font))])))]), "BT /T3 1 Tf (a) Tj ET");
    cases.push(("Type 3 glyph", doc));

    let mut doc = Document::new_empty();
    let group = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs");
    let mask = Object::Dict(dict(&[("S", Object::name("Luminosity")), ("G", Object::Ref(group))]));
    let masked = Object::Dict(dict(&[("SMask", mask)]));
    add_page(&mut doc, dict(&[("ExtGState", Object::Dict(dict(&[("M", masked)])))]), "/M gs");
    cases.push(("soft-mask group", doc));

    let mut doc = Document::new_empty();
    let on = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs");
    let ap = Object::Dict(dict(&[("N", Object::Dict(dict(&[("On", Object::Ref(on))])))]));
    let annot = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Widget")), ("AP", ap)])));
    let p = add_page(&mut doc, Dict::new(), "");
    doc.update_dict(p, |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annot)]))).unwrap();
    cases.push(("appearance state", doc));

    for (what, doc) in &cases {
        let found = walk(doc);
        assert!(found.asks() && found.page == Some(1), "{what}: {found:?}");
    }
}

/// A page that selects a tiling pattern whose tile asks for overprint, to fill and to stroke, and
/// sets a soft mask whose group is `content`.
fn pattern_then_mask(content: &str) -> Document {
    let mut doc = Document::new_empty();
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
    let group = form(&mut doc, Dict::new(), content);
    let mask = Object::Dict(dict(&[("S", Object::name("Luminosity")), ("G", Object::Ref(group))]));
    let masked = Object::Dict(dict(&[("SMask", mask)]));
    let resources = dict(&[("Pattern", Object::Dict(dict(&[("T", Object::Ref(tile))]))), ("ExtGState", Object::Dict(dict(&[("M", masked)])))]);
    add_page(&mut doc, resources, "/Pattern cs /T scn /Pattern CS /T SCN /M gs");
    doc
}

#[test]
fn a_pattern_in_force_counts_only_when_the_soft_mask_group_paints_with_it() {
    for content in ["", "0 g 0 0 1 1 re f", "0 g 0 0 1 1 re f 0 G 0 0 1 1 re S"] {
        let found = walk(&pattern_then_mask(content));
        assert!(!found.asks() && found.proven(), "{content:?}: {found:?}");
    }
    for content in ["0 0 1 1 re f", "0 g 0 0 1 1 re S"] {
        assert!(walk(&pattern_then_mask(content)).asks(), "{content:?}");
    }
}

fn xobjects(entries: &[(&str, ObjRef)]) -> Object {
    Object::Dict(dict(&entries.iter().map(|(k, r)| (*k, Object::Ref(*r))).collect::<Vec<_>>()))
}

#[test]
fn forms_that_draw_each_other_end_with_a_proven_answer() {
    let mut doc = Document::new_empty();
    let a = form(&mut doc, Dict::new(), "");
    let b = form(&mut doc, Dict::new(), "");
    for (r, content) in [(a, "/A Do /B Do"), (b, "/A Do")] {
        let resources = dict(&[("XObject", xobjects(&[("A", a), ("B", b)]))]);
        let d = dict(&[("Subtype", Object::name("Form")), ("Resources", Object::Dict(resources))]);
        doc.set(r, Object::Stream(Stream::from_raw(d, content.as_bytes().to_vec())));
    }
    add_page(&mut doc, dict(&[("XObject", xobjects(&[("A", a)]))]), "/A Do");

    let found = walk(&doc);
    assert!(!found.asks() && found.proven(), "{found:?}");
}

#[test]
fn a_form_without_resources_uses_those_of_the_stream_that_draws_it() {
    let mut doc = Document::new_empty();
    let bare = dict(&[("Subtype", Object::name("Form"))]);
    let f = stream(&mut doc, bare, "/Over gs");
    add_page(&mut doc, dict(&[("ExtGState", over()), ("XObject", xobjects(&[("F", f)]))]), "/F Do");

    let found = walk(&doc);
    assert!(found.asks() && found.object == Some(f.to_string()), "{found:?}");
}

#[test]
fn the_font_restored_by_q_and_q_decides_whether_glyphs_are_walked() {
    let page = |content: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        let plain = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Helvetica"))])));
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3), ("P", plain)]))]), content);
        walk(&doc)
    };

    let restored = page("BT /T3 1 Tf q /P 1 Tf Q (a) Tj ET");
    assert!(restored.asks(), "{restored:?}");
    let plain = page("BT /P 1 Tf q /T3 1 Tf Q (a) Tj ET");
    assert!(!plain.asks() && plain.proven(), "{plain:?}");
}

#[test]
fn every_cap_and_undecodable_stream_leaves_the_answer_unproven() {
    let mut doc = Document::new_empty();
    let inner = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs");
    let outer = form(&mut doc, dict(&[("XObject", xobjects(&[("I", inner)]))]), "/I Do");
    add_page(&mut doc, dict(&[("XObject", xobjects(&[("O", outer)]))]), "/O Do");
    let pages = pdfcraft_model::pages(&doc);
    assert!(overprint_use(&doc, &pages).asks());

    let capped = [
        ("nests deeper than", Limits { depth: 1, ..Limits::DOCUMENT }),
        ("streams, on page", Limits { streams: 1, ..Limits::DOCUMENT }),
        ("of decoded content", Limits { bytes: 4, ..Limits::DOCUMENT }),
    ];
    for (why, limits) in capped {
        let short = overprint_use_within(&doc, &pages, limits);
        assert!(!short.asks() && !short.proven(), "{why}: {short:?}");
        assert!(short.unwalked.iter().any(|r| r.contains(why)), "{why}: {short:?}");
    }

    for (filter, why) in [("FlateDecode", "damaged partway"), ("NoSuchDecode", "can't be decoded")] {
        let mut doc = Document::new_empty();
        let d = dict(&[("Subtype", Object::name("Form")), ("Filter", Object::name(filter))]);
        let broken = stream(&mut doc, d, "not deflate data");
        add_page(&mut doc, dict(&[("XObject", xobjects(&[("B", broken)]))]), "/B Do");
        let undecoded = walk(&doc);
        assert!(!undecoded.asks() && !undecoded.proven(), "{filter}: {undecoded:?}");
        assert!(undecoded.unwalked.iter().any(|r| r.contains(why)), "{filter}: {undecoded:?}");
    }

    let mut doc = Document::new_empty();
    add_page(&mut doc, Dict::new(), &"q ".repeat(MAX_SAVES + 1));
    let nested = walk(&doc);
    assert!(!nested.proven(), "{nested:?}");
    assert!(nested.unwalked.iter().any(|r| r.contains(&format!("nest deeper than {MAX_SAVES}"))), "{nested:?}");
}

#[test]
fn a_page_after_one_left_unread_is_not_called_the_first() {
    let mut doc = Document::new_empty();
    let first = add_page(&mut doc, Dict::new(), "0 0 9 9 re f");
    let broken = stream(&mut doc, dict(&[("Filter", Object::name("NoSuchDecode"))]), "/Over gs");
    doc.update_dict(first, |d| d.set(b"Contents".to_vec(), Object::Ref(broken))).unwrap();
    add_page(&mut doc, dict(&[("ExtGState", over())]), "/Over gs");

    let found = walk(&doc);
    assert!(found.page == Some(2) && !found.unwalked.is_empty(), "{found:?}");
    let line = overprint_line(&found);
    assert!(!line.contains("first") && line.contains("wasn't read before it"), "{line}");
    assert!(overprint_finding(&found).is_some_and(|x| x.message.contains("wasn't read before it")));
}

/// A page with a Type 3 font `T3` whose glyph `a` asks for overprint, a plain font `P`, and
/// a form `F`, without fonts of its own, that shows `a`.
fn text_in_a_form(content: &str) -> Overprint {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
    let plain = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Helvetica"))])));
    let f = form(&mut doc, Dict::new(), "BT (a) Tj ET");
    let on_page = dict(&[("Font", xobjects(&[("T3", t3), ("P", plain)])), ("XObject", xobjects(&[("F", f)]))]);
    add_page(&mut doc, on_page, content);
    walk(&doc)
}

#[test]
fn a_form_shows_its_text_in_the_font_in_force_where_it_is_drawn() {
    let inherited = text_in_a_form("/T3 1 Tf /F Do");
    assert!(inherited.asks(), "{inherited:?}");
    let after_another = text_in_a_form("/P 1 Tf /F Do /T3 1 Tf /F Do");
    assert!(after_another.asks(), "{after_another:?}");
    let plain = text_in_a_form("/P 1 Tf /F Do");
    assert!(!plain.asks() && plain.proven(), "{plain:?}");
}

#[test]
fn a_font_set_by_a_graphics_state_shows_its_glyphs() {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
    let g = Object::Dict(dict(&[("Font", Object::Array(vec![Object::Ref(t3), 1.into()]))]));
    add_page(&mut doc, dict(&[("ExtGState", Object::Dict(dict(&[("G", g)])))]), "/G gs BT (a) Tj ET");

    let found = walk(&doc);
    assert!(found.asks(), "{found:?}");
}

#[test]
fn a_glyph_shared_by_two_fonts_is_read_with_each_fonts_resources() {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let off = Object::Dict(dict(&[("Over", gstate(false))]));
    let a = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", off)])));
    let b = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
    add_page(&mut doc, dict(&[("Font", xobjects(&[("A", a), ("B", b)]))]), "BT /A 1 Tf (a) Tj /B 1 Tf (a) Tj ET");

    let found = walk(&doc);
    assert!(found.asks(), "{found:?}");
}

#[test]
fn only_the_glyphs_text_shows_are_read() {
    let shown = |content: &str| {
        let mut doc = Document::new_empty();
        let quiet = stream(&mut doc, Dict::new(), "0 0 d0 0 0 1 1 re f");
        let loud = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", quiet), ("b", loud)], Some(dict(&[("ExtGState", over())])));
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)]))]), content);
        walk(&doc)
    };

    let quiet = shown("BT /T3 1 Tf (aaa) Tj ET");
    assert!(!quiet.asks() && quiet.proven(), "{quiet:?}");
    for content in ["BT /T3 1 Tf (ab) Tj ET", "BT /T3 1 Tf [(a) -20 (b)] TJ ET"] {
        assert!(shown(content).asks(), "{content}");
    }
}

#[test]
fn a_glyph_s_own_resources_are_read_first() {
    let mut doc = Document::new_empty();
    // The glyph names `Over` only in its own resources; neither the font nor the page has it.
    let own = dict(&[("ExtGState", over())]);
    let glyph = stream(&mut doc, dict(&[("Resources", Object::Dict(own))]), "0 0 d0 /Over gs 0 0 1 1 re f");
    let t3 = type3(&mut doc, &[("a", glyph)], None);
    add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)]))]), "BT /T3 1 Tf (a) Tj ET");
    assert!(walk(&doc).asks());
}

#[test]
fn a_stray_operand_is_read_as_the_renderer_reads_it() {
    // The renderer takes the last operand of `gs` and `Do`, and the name before the size in `Tf`.
    let shown = |content: &str| {
        let mut doc = Document::new_empty();
        let f = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs 0 0 5 5 re f");
        let resources = dict(&[("ExtGState", over()), ("XObject", xobjects(&[("F", f)]))]);
        add_page(&mut doc, resources, content);
        walk(&doc)
    };
    assert!(shown("0 /Over gs 0 0 5 5 re f").asks(), "gs");
    assert!(shown("0 /F Do").asks(), "Do");
}

#[test]
fn glyphs_whose_names_cant_be_told_leave_the_walk_unproven() {
    let unproven = |encoding: Object| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 0 0 1 1 re f");
        let font =
            dict(&[("Subtype", Object::name("Type3")), ("CharProcs", Object::Dict(dict(&[("a", Object::Ref(glyph))]))), ("Encoding", encoding)]);
        let font = doc.add(Object::Dict(font));
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", font)]))]), "BT /T3 1 Tf (a) ' ET");
        walk(&doc)
    };
    let based = |differences: Vec<Object>| {
        Object::Dict(dict(&[("BaseEncoding", Object::name("StandardEncoding")), ("Differences", Object::Array(differences))]))
    };

    assert!(unproven(based(vec![97.into(), Object::name("a")])).proven(), "every shown code is named");
    for encoding in [
        Object::name("StandardEncoding"),
        based(vec![98.into(), Object::name("b")]),
        Object::Dict(dict(&[("Differences", Object::Array(vec![300.into(), Object::name("a")]))])),
        Object::Dict(dict(&[("Differences", Object::Array(vec![96.into(), Object::name("x"), Object::Real(1.5), Object::name("a")]))])),
    ] {
        let found = unproven(encoding.clone());
        assert!(!found.proven() && !found.asks(), "{encoding:?}: {found:?}");
    }
}

#[test]
fn a_font_a_graphics_state_sets_inside_a_save_ends_with_it() {
    let shown = |content: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        let g = Object::Dict(dict(&[("Font", Object::Array(vec![Object::Ref(t3), 1.into()]))]));
        add_page(&mut doc, dict(&[("ExtGState", Object::Dict(dict(&[("G", g)])))]), content);
        walk(&doc)
    };
    assert!(!shown("q /G gs Q BT (a) Tj ET").asks());
    assert!(shown("q /G gs BT (a) Tj ET Q").asks());
}

#[test]
fn a_glyph_named_indirectly_in_differences_is_read() {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let a = doc.add(Object::name("a"));
    let encoding = dict(&[("Differences", Object::Array(vec![97.into(), Object::Ref(a)]))]);
    let font = dict(&[
        ("Subtype", Object::name("Type3")),
        ("CharProcs", Object::Dict(dict(&[("a", Object::Ref(glyph))]))),
        ("Encoding", Object::Dict(encoding)),
        ("Resources", Object::Dict(dict(&[("ExtGState", over())]))),
    ]);
    let font = doc.add(Object::Dict(font));
    add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", font)]))]), "BT /T3 1 Tf (a) Tj ET");

    let found = walk(&doc);
    assert!(found.asks(), "{found:?}");
}

#[test]
fn a_graphics_state_font_that_cant_be_read_leaves_the_walk_unproven() {
    let mut doc = Document::new_empty();
    let g = Object::Dict(dict(&[("Font", 5.into())]));
    add_page(&mut doc, dict(&[("ExtGState", Object::Dict(dict(&[("G", g)])))]), "/G gs BT (a) Tj ET");

    let found = walk(&doc);
    assert!(!found.asks() && !found.proven(), "{found:?}");
}

/// A page whose tiling pattern `T` asks for overprint, with `content` and, as `F`, a form that
/// paints with the colour it is drawn with.
fn painted(content: &str) -> Overprint {
    let mut doc = Document::new_empty();
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
    let f = form(&mut doc, Dict::new(), "0 0 1 1 re f");
    add_page(&mut doc, dict(&[("Pattern", xobjects(&[("T", tile)])), ("XObject", xobjects(&[("F", f)]))]), content);
    walk(&doc)
}

#[test]
fn a_pattern_is_read_when_it_paints_not_when_it_is_selected() {
    for content in [
        "/Pattern cs /T scn",
        "q /Pattern cs /T scn Q 0 0 9 9 re f",
        "/Pattern cs /T scn 0 g 0 0 9 9 re f",
        "/Pattern cs /T scn 0 0 9 9 re S",
        "/Pattern cs /T scn BT () Tj [] TJ ET",
    ] {
        let found = painted(content);
        assert!(!found.asks() && found.proven(), "{content}: {found:?}");
    }
    for content in
        ["q /Pattern cs /T scn 0 0 9 9 re f Q", "/Pattern CS /T SCN 0 0 9 9 re S", "/Pattern cs /T scn /F Do", "/Pattern cs /T scn BT (x) Tj ET"]
    {
        assert!(painted(content).asks(), "{content}");
    }
}

#[test]
fn a_pattern_cell_starts_with_the_font_its_parent_stream_starts_with() {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
    let plain = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Helvetica"))])));
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), "BT (a) Tj ET");
    let f = form(
        &mut doc,
        dict(&[("Font", xobjects(&[("P", plain)])), ("Pattern", xobjects(&[("T", tile)]))]),
        "/P 1 Tf /Pattern cs /T scn 0 0 9 9 re f",
    );
    add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)])), ("XObject", xobjects(&[("F", f)]))]), "/T3 1 Tf /F Do");

    let found = walk(&doc);
    assert!(found.asks(), "{found:?}");
}

#[test]
fn a_stream_cut_off_by_depth_is_still_read_where_it_is_shallower() {
    let mut doc = Document::new_empty();
    let bare = || dict(&[("Subtype", Object::name("Form"))]);
    let target = stream(&mut doc, bare(), "/Over gs");
    let outer = stream(&mut doc, bare(), "/Target Do");
    add_page(&mut doc, dict(&[("ExtGState", over()), ("XObject", xobjects(&[("Outer", outer), ("Target", target)]))]), "/Outer Do /Target Do");

    let found = overprint_use_within(&doc, &pdfcraft_model::pages(&doc), Limits { depth: 1, ..Limits::DOCUMENT });
    assert!(found.asks() && found.object == Some(target.to_string()), "{found:?}");
}

#[test]
fn a_glyph_procedure_that_is_not_a_stream_leaves_the_walk_unproven() {
    let mut doc = Document::new_empty();
    let not_a_stream = doc.add(Object::Dict(Dict::new()));
    let t3 = type3(&mut doc, &[("a", not_a_stream)], None);
    add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)]))]), "BT /T3 1 Tf (a) Tj ET");

    let found = walk(&doc);
    assert!(!found.asks() && !found.proven(), "{found:?}");
}

#[test]
fn text_that_shows_no_glyphs_needs_no_encoding() {
    let mut doc = Document::new_empty();
    let font = dict(&[("Subtype", Object::name("Type3")), ("CharProcs", Object::Dict(Dict::new())), ("Encoding", Object::name("StandardEncoding"))]);
    let font = doc.add(Object::Dict(font));
    add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", font)]))]), "BT /T3 1 Tf () Tj [] TJ ET");

    let found = walk(&doc);
    assert!(!found.asks() && found.proven(), "{found:?}");
}

#[test]
fn a_glyph_without_resources_uses_those_of_the_page_it_is_on() {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let t3 = type3(&mut doc, &[("a", glyph)], None);
    let quiet = || Object::Dict(dict(&[("Over", gstate(false))]));
    let f = form(&mut doc, dict(&[("ExtGState", quiet()), ("Font", xobjects(&[("T3", t3)]))]), "BT /T3 1 Tf (a) Tj ET");
    // Page 1 binds `Over` to a state without overprint, page 2 to one with it; both draw `F`.
    add_page(&mut doc, dict(&[("ExtGState", quiet()), ("XObject", xobjects(&[("F", f)]))]), "/F Do");
    add_page(&mut doc, dict(&[("ExtGState", over()), ("XObject", xobjects(&[("F", f)]))]), "/F Do");

    let found = walk(&doc);
    assert!(found.asks() && found.page == Some(2), "{found:?}");
}

#[test]
fn a_long_differences_array_is_read_only_as_far_as_the_allowance_goes() {
    let doc = Document::new_empty();
    let mut list = vec![Object::Int(0)];
    list.extend((0..200).map(|_| Object::name("g")));
    let encoding = dict(&[("Differences", Object::Array(list.clone()))]);
    let font = Object::Dict(dict(&[("Subtype", Object::name("Type3")), ("Encoding", Object::Dict(encoding))]));
    let read = |allowance: usize| {
        let mut calls = 0usize;
        let glyphs = Glyphs::read(&doc, &Held::of(&doc, &font), &mut || {
            calls += 1;
            calls <= allowance
        });
        (glyphs.is_some(), calls)
    };

    let (whole, calls) = read(usize::MAX);
    assert!(whole && calls > list.len(), "{calls}");
    let (cut, calls) = read(3);
    assert!(!cut && calls < list.len(), "{calls}");
}

#[test]
fn a_form_paints_with_the_pattern_it_inherits_and_a_request_only_its_font_makes_is_a_doubt() {
    // `T` shows `a`, which `T3`'s glyph draws with overprint, in the font in force. The cell starts
    // with the page's starting state, which has no font (§8.7.3.1), so only a reading in the
    // font `F` starts with draws the glyph: that is a doubt, not a request.
    let inherits = |form_content: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), "BT (a) Tj ET");
        let f = form(&mut doc, Dict::new(), form_content);
        let resources = dict(&[("Font", xobjects(&[("T3", t3)])), ("Pattern", xobjects(&[("T", tile)])), ("XObject", xobjects(&[("F", f)]))]);
        add_page(&mut doc, resources, "/T3 1 Tf /Pattern cs /T scn /F Do");
        walk(&doc)
    };

    let fills = inherits("0 0 1 1 re f");
    assert!(!fills.asks() && !fills.proven() && fills.unwalked.iter().any(|w| w.contains("form's font")), "{fills:?}");
    let solid = inherits("0 g 0 0 1 1 re f");
    assert!(!solid.asks() && solid.proven(), "{solid:?}");
}

#[test]
fn a_form_drawn_again_and_again_under_one_pattern_is_walked_once() {
    let mut doc = Document::new_empty();
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), "0 0 1 1 re f");
    let f = form(&mut doc, Dict::new(), "0 0 1 1 re f");
    let resources = dict(&[("Pattern", xobjects(&[("T", tile)])), ("XObject", xobjects(&[("F", f)]))]);
    let draws = 40;
    add_page(&mut doc, resources, &format!("/Pattern cs /T scn {}", "/F Do ".repeat(draws)));
    let limits = Limits { streams: 8, ..Limits::DOCUMENT };
    assert!(limits.streams < draws);

    let within = |streams: usize| overprint_use_within(&doc, &pdfcraft_model::pages(&doc), Limits { streams, ..Limits::DOCUMENT });
    let found = within(limits.streams);
    assert!(!found.asks() && found.proven(), "{found:?}");
    assert_eq!(found, walk(&doc));
    // The whole walk takes as many streams as there are distinct streams, `F` and the tile, so
    // `F` is entered once and its 39 other draws are taken as done.
    let fewest = (1..=draws).find(|&n| within(n).proven());
    assert_eq!(fewest, Some(2), "{fewest:?}");
    assert!(!within(1).proven());
}

#[test]
fn a_tile_starts_with_the_font_the_stream_naming_its_pattern_started_with() {
    // Form `F` names the pattern `T` and sets no font; the tile shows `a` without `Tf`, so it
    // draws `T3`'s glyph, which turns overprint on, only when `F` is drawn with `T3` in force.
    let drawn = |page_content: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), "BT (a) Tj ET");
        let f = form(&mut doc, dict(&[("Pattern", xobjects(&[("T", tile)]))]), "/Pattern cs /T scn 0 0 1 1 re f");
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)])), ("XObject", xobjects(&[("F", f)]))]), page_content);
        (walk(&doc), glyph)
    };

    let (with_font, glyph) = drawn("/T3 1 Tf /F Do");
    assert!(with_font.asks() && with_font.object == Some(glyph.to_string()), "{with_font:?}");
    let (without, _) = drawn("/F Do");
    assert!(!without.asks() && without.proven(), "{without:?}");
}

#[test]
fn a_tile_a_form_inherits_starts_with_the_font_its_holder_started_with() {
    // `H` names the pattern `T` and selects it, then sets a font that is not Type 3 and draws
    // `F`, which fills with the pattern it inherits. The tile shows `a` without `Tf`, so it
    // draws `T3`'s glyph, which turns overprint on, only when `H` was entered with `T3` in force:
    // `F` itself starts with the other font.
    let drawn = |page_content: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        let plain = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Helvetica"))])));
        let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), "BT (a) Tj ET");
        let f = form(&mut doc, Dict::new(), "0 0 1 1 re f");
        let held = dict(&[("Font", xobjects(&[("P", plain)])), ("Pattern", xobjects(&[("T", tile)])), ("XObject", xobjects(&[("F", f)]))]);
        let h = form(&mut doc, held, "/Pattern cs /T scn /P 1 Tf /F Do");
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)])), ("XObject", xobjects(&[("H", h)]))]), page_content);
        (walk(&doc), glyph)
    };

    let (entered_with_t3, glyph) = drawn("/T3 1 Tf /H Do");
    assert!(entered_with_t3.asks() && entered_with_t3.object == Some(glyph.to_string()), "{entered_with_t3:?}");
    // `F` is drawn under `T` twice, first from `H` entered with no font, then with `T3`: the
    // second is a different walk, not one taken as done.
    let (twice, glyph) = drawn("/H Do /T3 1 Tf /H Do");
    assert!(twice.asks() && twice.object == Some(glyph.to_string()), "{twice:?}");
    let (without, _) = drawn("/H Do");
    assert!(!without.asks() && without.proven(), "{without:?}");
}

#[test]
fn a_long_differences_array_counts_against_the_walk_s_operators() {
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 0 0 1 1 re f");
    let entries = 150;
    let t3 = type3(&mut doc, &vec![("a", glyph); entries], None);
    add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)]))]), "BT /T3 1 Tf (a) Tj ET");
    let operators = 40;
    assert!(operators < entries as u64);

    let whole = walk(&doc);
    assert!(!whole.asks() && whole.proven(), "{whole:?}");
    let short = overprint_use_within(&doc, &pdfcraft_model::pages(&doc), Limits { operators, ..Limits::DOCUMENT });
    assert!(!short.proven(), "{short:?}");
}

#[test]
fn ordinary_text_paints_with_the_patterns_its_rendering_mode_uses() {
    // `T` asks for overprint; the font is not Type 3, so only the mode decides (§9.3.6).
    for content in [
        "/Pattern CS /T SCN BT (x) Tj ET",
        "/Pattern cs /T scn BT 1 Tr (x) Tj ET",
        "/Pattern cs /T scn /Pattern CS /T SCN BT 3 Tr (x) Tj ET",
        "/Pattern cs /T scn /Pattern CS /T SCN BT 7 Tr (x) Tj ET",
        "/Pattern CS /T SCN q 1 Tr Q BT (x) Tj ET",
    ] {
        let found = painted(content);
        assert!(!found.asks() && found.proven(), "{content}: {found:?}");
    }
    for content in [
        "/Pattern cs /T scn BT (x) Tj ET",
        "/Pattern CS /T SCN BT 1 Tr (x) Tj ET",
        "/Pattern CS /T SCN BT 2 Tr (x) Tj ET",
        "/Pattern cs /T scn BT 6 Tr (x) Tj ET",
    ] {
        assert!(painted(content).asks(), "{content}");
    }
    let unread = painted("/Pattern cs /T scn BT 9 Tr (x) Tj ET");
    assert!(!unread.asks() && !unread.proven(), "{unread:?}");
}

#[test]
fn a_type3_font_s_glyphs_run_in_every_rendering_mode_but_invisible() {
    let shown = |mode: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)]))]), &format!("BT /T3 1 Tf {mode} Tr (a) Tj ET"));
        walk(&doc)
    };
    assert!(shown("7").asks() && shown("1").asks());
    let invisible = shown("3");
    assert!(!invisible.asks() && invisible.proven(), "{invisible:?}");
}

/// A content stream starting with an inline image whose parameters can't be read, so where it
/// ends is a guess.
const AMBIGUOUS_IMAGE: &str = "BI /W 1 /H ] ID x EI ";

#[test]
fn a_request_after_an_inline_image_that_ends_by_guess_is_not_proven() {
    assert!(pdfcraft_content::parse(AMBIGUOUS_IMAGE.as_bytes()).ambiguous_images > 0);
    let mut doc = Document::new_empty();
    let f = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs");
    let resources = || dict(&[("ExtGState", over()), ("XObject", xobjects(&[("F", f)]))]);
    let mut after = Document::new_empty();
    add_page(&mut after, dict(&[("ExtGState", over())]), &format!("{AMBIGUOUS_IMAGE}/Over gs"));
    let found = walk(&after);
    assert!(!found.asks() && !found.proven() && found.unwalked.iter().any(|w| w.contains("inline image")), "{found:?}");

    add_page(&mut doc, resources(), &format!("{AMBIGUOUS_IMAGE}/F Do"));
    let drawn = walk(&doc);
    assert!(!drawn.asks() && !drawn.proven(), "{drawn:?}");

    let mut before = Document::new_empty();
    add_page(&mut before, dict(&[("ExtGState", over())]), &format!("/Over gs {AMBIGUOUS_IMAGE}"));
    assert!(walk(&before).asks());
}

#[test]
fn a_form_whose_tile_was_cut_off_by_depth_is_walked_again_where_it_is_shallower() {
    let mut doc = Document::new_empty();
    let bare = || dict(&[("Subtype", Object::name("Form"))]);
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
    let f = stream(&mut doc, bare(), "0 0 1 1 re f");
    let outer = stream(&mut doc, bare(), "/F Do");
    add_page(
        &mut doc,
        dict(&[("Pattern", xobjects(&[("P", tile)])), ("XObject", xobjects(&[("Outer", outer), ("F", f)]))]),
        "/Pattern cs /P scn /Outer Do /F Do",
    );

    let found = overprint_use_within(&doc, &pdfcraft_model::pages(&doc), Limits { depth: 2, ..Limits::DOCUMENT });
    assert!(found.asks() && found.object == Some(tile.to_string()), "{found:?}");
}

#[test]
fn only_a_stencil_mask_paints_with_the_fill_pattern() {
    let drawn = |image: Dict, content: &str| {
        let mut doc = Document::new_empty();
        let tile =
            stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
        let mut d = dict(&[("Subtype", Object::name("Image")), ("Width", Object::Int(1)), ("Height", Object::Int(1))]);
        for (k, v) in image.iter() {
            d.set(k.to_vec(), v.clone());
        }
        let x = stream(&mut doc, d, "\0");
        add_page(&mut doc, dict(&[("Pattern", xobjects(&[("T", tile)])), ("XObject", xobjects(&[("X", x)]))]), content);
        walk(&doc)
    };
    let sampled = || dict(&[("BitsPerComponent", Object::Int(8)), ("ColorSpace", Object::name("DeviceGray"))]);
    let stencil = || dict(&[("BitsPerComponent", Object::Int(1)), ("ImageMask", Object::Bool(true))]);
    let both = "/Pattern cs /T scn /Pattern CS /T SCN /X Do";
    let quiet = drawn(sampled(), both);
    assert!(!quiet.asks() && quiet.proven(), "{quiet:?}");
    let stroke_only = drawn(stencil(), "/Pattern CS /T SCN /X Do");
    assert!(!stroke_only.asks() && stroke_only.proven(), "{stroke_only:?}");
    assert!(drawn(stencil(), both).asks());

    let inline = |content: &str| painted(&format!("/Pattern cs /T scn {content}"));
    let sampled = inline("BI /W 1 /H 1 /BPC 8 /CS /G ID \u{1} EI");
    assert!(!sampled.asks() && sampled.proven(), "{sampled:?}");
    assert!(inline("BI /W 1 /H 1 /BPC 1 /IM true ID \u{1} EI").asks());
}

#[test]
fn a_hit_only_the_painting_form_s_font_finds_is_not_proven() {
    // `H` names and selects `T`, sets the Type 3 font and draws `F`, which fills with `T`. The
    // tile shows `a` without `Tf`, so it runs `T3`'s glyph only when `H` starts in `T3`.
    let drawn = |page_content: &str| {
        let mut doc = Document::new_empty();
        let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
        let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
        let plain = doc.add(Object::Dict(dict(&[("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Helvetica"))])));
        let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), "BT (a) Tj ET");
        let f = form(&mut doc, Dict::new(), "0 0 1 1 re f");
        let held = dict(&[("Font", xobjects(&[("T3", t3)])), ("Pattern", xobjects(&[("T", tile)])), ("XObject", xobjects(&[("F", f)]))]);
        let h = form(&mut doc, held, "/Pattern cs /T scn /T3 1 Tf /F Do");
        add_page(&mut doc, dict(&[("Font", xobjects(&[("P", plain), ("T3", t3)])), ("XObject", xobjects(&[("H", h)]))]), page_content);
        walk(&doc)
    };

    let plain = drawn("/P 1 Tf /H Do");
    assert!(!plain.asks() && !plain.proven(), "{plain:?}");
    let entered_with_t3 = drawn("/T3 1 Tf /H Do");
    assert!(entered_with_t3.asks() && entered_with_t3.proven(), "{entered_with_t3:?}");
}

#[test]
fn a_tile_named_in_a_form_paints_with_the_pattern_the_form_inherits() {
    // The page fills with `P`, which asks for overprint, and draws `F`; `F` strokes with its own
    // tile `U`, whose cell fills without setting a colour, so with the fill `F` started with.
    let drawn = |cell: &str| {
        let mut doc = Document::new_empty();
        let p = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
        let u = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(Dict::new()))]), cell);
        let f = form(&mut doc, dict(&[("Pattern", xobjects(&[("U", u)]))]), "/Pattern CS /U SCN 0 0 1 1 re S");
        add_page(&mut doc, dict(&[("Pattern", xobjects(&[("P", p)])), ("XObject", xobjects(&[("F", f)]))]), "/Pattern cs /P scn /F Do");
        (walk(&doc), p)
    };

    let (inherited, p) = drawn("0 0 1 1 re f");
    assert!(inherited.asks() && inherited.object == Some(p.to_string()), "{inherited:?}");
    let (solid, _) = drawn("0 g 0 0 1 1 re f");
    assert!(!solid.asks() && solid.proven(), "{solid:?}");
}

#[test]
fn a_glyph_name_without_a_readable_char_procs_dictionary_is_not_proven() {
    for procs in [Some(Object::Int(17)), None] {
        let mut doc = Document::new_empty();
        let encoding = dict(&[("Differences", Object::Array(vec![Object::Int(97), Object::name("a")]))]);
        let mut font = dict(&[("Subtype", Object::name("Type3")), ("Encoding", Object::Dict(encoding))]);
        if let Some(procs) = procs.clone() {
            font.set(b"CharProcs".to_vec(), procs);
        }
        let t3 = doc.add(Object::Dict(font));
        add_page(&mut doc, dict(&[("Font", xobjects(&[("T3", t3)]))]), "BT /T3 1 Tf (a) Tj ET");

        let found = walk(&doc);
        assert!(!found.asks() && !found.proven(), "{procs:?}: {found:?}");
    }
}

#[test]
fn a_form_walked_under_invisible_text_is_walked_again_when_its_text_shows() {
    // `F` shows text filled with the shading pattern `S`, whose graphics state asks for overprint.
    let drawn = |content: &str| {
        let mut doc = Document::new_empty();
        let shading = doc.add(Object::Dict(dict(&[("PatternType", Object::Int(2)), ("ExtGState", gstate(true))])));
        let f = form(&mut doc, dict(&[("Pattern", xobjects(&[("S", shading)]))]), "/Pattern cs /S scn BT (x) Tj ET");
        add_page(&mut doc, dict(&[("XObject", xobjects(&[("F", f)]))]), content);
        (walk(&doc), f)
    };

    let (invisible, _) = drawn("3 Tr /F Do");
    assert!(!invisible.asks() && invisible.proven(), "{invisible:?}");
    let (shown, f) = drawn("3 Tr /F Do 0 Tr /F Do");
    assert!(shown.asks() && shown.object == Some(f.to_string()), "{shown:?}");
}

#[test]
fn a_form_walked_under_a_doubt_is_walked_again_where_there_is_none() {
    // `A` draws `F` after an inline image whose end is a guess; the page then draws `F` itself.
    let mut doc = Document::new_empty();
    let f = form(&mut doc, dict(&[("ExtGState", over())]), "/Over gs");
    let a = form(&mut doc, dict(&[("XObject", xobjects(&[("F", f)]))]), &format!("{AMBIGUOUS_IMAGE}/F Do"));
    let p = add_page(&mut doc, dict(&[("XObject", xobjects(&[("A", a), ("F", f)]))]), "/A Do");
    let doubted = walk(&doc);
    assert!(!doubted.asks() && !doubted.proven(), "{doubted:?}");

    let contents = doc.get(p).as_dict().and_then(|d| d.reference(b"Contents")).unwrap();
    doc.set(contents, Object::Stream(Stream::from_raw(Dict::new(), b"/A Do /F Do".to_vec())));
    let found = walk(&doc);
    assert!(found.asks() && found.object == Some(f.to_string()), "{found:?}");
}

/// Type 3 text `(a)` shown after `content`, where `T`, a tiling pattern, asks for overprint and
/// the glyph `a` is drawn by `glyph`.
fn glyph_painted(glyph: &str, content: &str) -> Overprint {
    let mut doc = Document::new_empty();
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
    let a = stream(&mut doc, Dict::new(), glyph);
    let t3 = type3(&mut doc, &[("a", a)], Some(Dict::new()));
    add_page(
        &mut doc,
        dict(&[("Pattern", xobjects(&[("T", tile)])), ("Font", xobjects(&[("T3", t3)]))]),
        &format!("{content} BT /T3 1 Tf (a) Tj ET"),
    );
    walk(&doc)
}

#[test]
fn a_type3_glyph_paints_with_a_pattern_in_force_only_where_it_inherits_that_colour() {
    let (fill, stroke) = ("/Pattern cs /T scn", "/Pattern CS /T SCN");
    // A glyph that sets its own colour, or paints only the other way, uses no pattern in force.
    for (glyph, content) in [
        ("0 0 d0 1 0 0 rg 0 0 1 1 re f", stroke),
        ("0 0 d0 1 0 0 rg 0 0 1 1 re f", fill),
        ("0 0 d0 0 0 1 1 re f", stroke),
        ("0 0 d0 0 0 1 1 re S", fill),
    ] {
        let found = glyph_painted(glyph, content);
        assert!(!found.asks() && found.proven(), "{glyph} after {content}: {found:?}");
    }
    // One that paints in the colour it inherits does; after `d1`, a colour it sets is ignored.
    for (glyph, content) in [
        ("0 0 d0 0 0 1 1 re f", fill),
        ("0 0 d0 0 0 1 1 re S", stroke),
        ("0 0 0 0 1 1 d1 1 0 0 rg 0 0 1 1 re f", fill),
        ("0 0 0 0 1 1 d1 0 G 0 0 1 1 re S", stroke),
    ] {
        assert!(glyph_painted(glyph, content).asks(), "{glyph} after {content}");
    }
}

#[test]
fn a_type3_font_held_directly_is_read_where_it_is_held() {
    // The same font inline in the page's font resources and in a graphics state's `/Font`.
    let mut doc = Document::new_empty();
    let glyph = stream(&mut doc, Dict::new(), "0 0 d0 /Over gs 0 0 1 1 re f");
    let t3 = type3(&mut doc, &[("a", glyph)], Some(dict(&[("ExtGState", over())])));
    let font = (*doc.get(t3)).clone();
    let g = Object::Dict(dict(&[("Font", Object::Array(vec![font.clone(), 1.into()]))]));
    add_page(&mut doc, dict(&[("Font", Object::Dict(dict(&[("T3", font)])))]), "BT /T3 1 Tf (a) Tj ET");
    add_page(&mut doc, dict(&[("ExtGState", Object::Dict(dict(&[("G", g)])))]), "/G gs BT (a) Tj ET");

    let found = walk(&doc);
    assert!(found.asks() && found.page == Some(1), "{found:?}");
    let second = overprint_use(&doc, &pdfcraft_model::pages(&doc)[1..]);
    assert!(second.asks(), "{second:?}");
}

#[test]
fn a_d1_after_a_glyph_s_first_operator_leaves_the_walk_unproven() {
    let fill = "/Pattern cs /T scn";
    // A reader that honoured these would fill with `T`; one that didn't would not.
    for glyph in ["1 0 0 rg 0 0 0 0 1 1 d1 0 0 1 1 re f", "0 0 d0 1 0 0 rg 0 0 0 0 1 1 d1 0 0 1 1 re f"] {
        let found = glyph_painted(glyph, fill);
        assert!(!found.asks() && !found.proven(), "{glyph}: {found:?}");
    }
    // Painting after one is a doubt, not a hit.
    let after = glyph_painted("0 0 d0 0 0 0 0 1 1 d1 0 0 1 1 re f", fill);
    assert!(!after.asks() && !after.proven(), "{after:?}");
}

#[test]
fn a_glyph_paints_with_the_colour_in_force_when_it_paints() {
    let fill = "/Pattern cs /T scn";
    // A colour set only after the paint, or set inside `q` and `Q`, leaves the paint inherited.
    for glyph in ["0 0 d0 0 0 1 1 re f 1 0 0 rg", "0 0 d0 q 1 0 0 rg Q 0 0 1 1 re f"] {
        assert!(glyph_painted(glyph, fill).asks(), "{glyph}");
    }
}

#[test]
fn what_a_glyph_draws_paints_with_the_colour_the_glyph_inherits() {
    let fill = "/Pattern cs /T scn";
    // A stencil mask drawn inline in the glyph fills with the inherited pattern.
    let mask = glyph_painted("0 0 d0 BI /W 1 /H 1 /BPC 1 /IM true ID \u{1} EI", fill);
    assert!(mask.asks(), "{mask:?}");

    // So does a form the glyph draws that fills without setting a colour.
    let mut doc = Document::new_empty();
    let tile = stream(&mut doc, dict(&[("PatternType", Object::Int(1)), ("Resources", Object::Dict(dict(&[("ExtGState", over())])))]), "/Over gs");
    let f = form(&mut doc, Dict::new(), "0 0 1 1 re f");
    let a = stream(&mut doc, Dict::new(), "0 0 d0 /F Do");
    let t3 = type3(&mut doc, &[("a", a)], Some(dict(&[("XObject", xobjects(&[("F", f)]))])));
    add_page(&mut doc, dict(&[("Pattern", xobjects(&[("T", tile)])), ("Font", xobjects(&[("T3", t3)]))]), &format!("{fill} BT /T3 1 Tf (a) Tj ET"));
    let drawn = walk(&doc);
    assert!(drawn.asks() && drawn.object == Some(tile.to_string()), "{drawn:?}");
}
