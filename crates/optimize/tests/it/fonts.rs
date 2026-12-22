//! Slimming embedded TrueType fonts (`Settings::slim_fonts`).

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
use pdfcraft_optimize::{Settings, optimize};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId16, MetadataProvider, Tag};

fn be16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_be_bytes());
}

/// A font file of `tables`, in tag order (checksums left at zero: readers don't check them).
fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut tables = tables.to_vec();
    tables.sort_by_key(|(t, _)| **t);
    let n = tables.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    for v in [n, 16 * 4, 2, n * 16 - 64] {
        be16(&mut out, v);
    }
    let mut at = 12 + tables.len() * 16;
    for (tag, body) in &tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(at as u32).to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        at += body.len().div_ceil(4) * 4;
    }
    for (_, body) in &tables {
        out.extend_from_slice(body);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    out
}

/// A subset as a layout program writes one: four glyphs (`.notdef`, space, A, B), only A with an
/// outline, B left empty as unused; a `cmap` mapping space, A and B; glyph names for A and B; and
/// a `GSUB` no PDF reader reads.
fn subset_font() -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[38..40].copy_from_slice(&700u16.to_be_bytes());
    head[40..42].copy_from_slice(&700u16.to_be_bytes());
    let mut maxp = Vec::new();
    maxp.extend_from_slice(&0x0000_5000u32.to_be_bytes());
    be16(&mut maxp, 4);
    // A: a square, (100,0) to (600,700).
    let mut a = Vec::new();
    for v in [1i16, 100, 0, 600, 700] {
        a.extend_from_slice(&v.to_be_bytes());
    }
    be16(&mut a, 3);
    be16(&mut a, 0);
    a.extend_from_slice(&[1, 1, 1, 1]);
    for v in [100i16, 500, 0, -500, 0, 0, 700, 0] {
        a.extend_from_slice(&v.to_be_bytes());
    }
    let mut loca = Vec::new();
    for off in [0u16, 0, 0, a.len() as u16 / 2, a.len() as u16 / 2] {
        be16(&mut loca, off);
    }
    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800u16.to_be_bytes());
    hhea[34..36].copy_from_slice(&4u16.to_be_bytes());
    let mut hmtx = Vec::new();
    for _ in 0..4 {
        be16(&mut hmtx, 700);
        be16(&mut hmtx, 0);
    }
    // Format 4: space → 1, A → 2, B → 3.
    let segs: [(u16, u16, u16); 3] = [(0x20, 0x20, 1u16.wrapping_sub(0x20)), (0x41, 0x42, 2u16.wrapping_sub(0x41)), (0xFFFF, 0xFFFF, 1)];
    let mut sub = Vec::new();
    for v in [4u16, 16 + 8 * 3, 0, 6, 4, 1, 2] {
        be16(&mut sub, v);
    }
    segs.iter().for_each(|s| be16(&mut sub, s.1));
    be16(&mut sub, 0);
    segs.iter().for_each(|s| be16(&mut sub, s.0));
    segs.iter().for_each(|s| be16(&mut sub, s.2));
    segs.iter().for_each(|_| be16(&mut sub, 0));
    let mut cmap = Vec::new();
    for v in [0u16, 1, 3, 1] {
        be16(&mut cmap, v);
    }
    cmap.extend_from_slice(&12u32.to_be_bytes());
    cmap.extend_from_slice(&sub);
    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0002_0000u32.to_be_bytes());
    for v in [4u16, 0, 3, 258, 259] {
        be16(&mut post, v);
    }
    for name in [&b"A.alt"[..], b"B.alt"] {
        post.push(name.len() as u8);
        post.extend_from_slice(name);
    }
    sfnt(&[
        (b"head", head),
        (b"maxp", maxp),
        (b"glyf", a),
        (b"loca", loca),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"cmap", cmap),
        (b"post", post),
        // Varied, as real lookups are: they don't compress to nothing.
        (b"GSUB", (0..2000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect()),
    ])
}

/// A simple TrueType font on font program `file`, with a `/ToUnicode` map or not.
fn truetype(doc: &mut Document, file: ObjRef, to_unicode: bool) -> ObjRef {
    let mut fd = Dict::new();
    fd.set(b"Type".to_vec(), Object::name("FontDescriptor"));
    fd.set(b"FontName".to_vec(), Object::name("AAAAAA+Test"));
    fd.set(b"Flags".to_vec(), Object::Int(32));
    fd.set(b"FontBBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 700.into(), 700.into()]));
    for (k, v) in [(&b"ItalicAngle"[..], 0), (b"Ascent", 800), (b"Descent", 0), (b"CapHeight", 700), (b"StemV", 80)] {
        fd.set(k.to_vec(), Object::Int(v));
    }
    fd.set(b"FontFile2".to_vec(), Object::Ref(file));
    let fd = doc.add(Object::Dict(fd));
    let mut f = Dict::new();
    f.set(b"Type".to_vec(), Object::name("Font"));
    f.set(b"Subtype".to_vec(), Object::name("TrueType"));
    f.set(b"BaseFont".to_vec(), Object::name("AAAAAA+Test"));
    f.set(b"FirstChar".to_vec(), Object::Int(32));
    f.set(b"LastChar".to_vec(), Object::Int(66));
    f.set(b"Widths".to_vec(), Object::Array((32..=66).map(|_| Object::Int(700)).collect()));
    f.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    f.set(b"FontDescriptor".to_vec(), Object::Ref(fd));
    if to_unicode {
        let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange \
            2 beginbfchar <20> <0020> <41> <0041> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
        let r = doc.add(Object::Stream(Stream::flate(Dict::new(), cmap)));
        f.set(b"ToUnicode".to_vec(), Object::Ref(r));
    }
    doc.add(Object::Dict(f))
}

/// A document whose one page writes "A A" with each of `fonts`, one line each.
fn document(build: impl FnOnce(&mut Document, ObjRef) -> Vec<ObjRef>) -> (Document, ObjRef) {
    let mut doc = Document::new_empty();
    let mut d = Dict::new();
    let font = subset_font();
    d.set(b"Length1".to_vec(), Object::Int(font.len() as i64));
    let file = doc.add(Object::Stream(Stream::flate(d, &font)));
    let fonts = build(&mut doc, file);
    let mut res_fonts = Dict::new();
    let mut content = String::new();
    for (i, f) in fonts.iter().enumerate() {
        res_fonts.set(format!("F{i}").into_bytes(), Object::Ref(*f));
        content += &format!("BT /F{i} 40 Tf 20 {} Td (A A) Tj ET ", 700 - i as i64 * 60);
    }
    let pages = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).unwrap();
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(res_fonts));
    let c = doc.add(Object::Stream(Stream::from_raw(Dict::new(), content.into_bytes())));
    let mut p = Dict::new();
    p.set(b"Type".to_vec(), Object::name("Page"));
    p.set(b"Parent".to_vec(), Object::Ref(pages));
    p.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 300.into(), 800.into()]));
    p.set(b"Resources".to_vec(), Object::Dict(res));
    p.set(b"Contents".to_vec(), Object::Ref(c));
    let r = doc.add(Object::Dict(p));
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(r)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    (doc, file)
}

fn program(doc: &Document, file: ObjRef) -> Vec<u8> {
    match &*doc.get(file) {
        Object::Stream(s) => {
            let data = s.decoded_strict().unwrap();
            assert_eq!(s.dict.int(b"Length1"), Some(data.len() as i64), "Length1 is the program's length");
            data
        }
        _ => panic!("not a stream"),
    }
}

fn render(doc: &Document) -> Vec<u8> {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let mut r = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let out = r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    out.rgba.to_vec()
}

fn slim() -> Settings {
    Settings { slim_fonts: true, ..Settings::default() }
}

#[test]
fn a_subset_loses_its_layout_tables_and_the_map_entries_of_its_empty_glyphs() {
    let (mut doc, file) = document(|doc, file| vec![truetype(doc, file, true)]);
    let before_page = render(&doc);
    let before = program(&doc, file);
    let report = optimize(&mut doc, &slim()).unwrap();
    assert_eq!(report.fonts_slimmed, 1, "{report:?}");
    assert!(report.font_bytes_after < report.font_bytes_before, "{report:?}");
    let after = program(&doc, file);
    assert!(after.len() < before.len());

    let font = FontRef::new(&after).unwrap();
    assert!(font.table_data(Tag::new(b"GSUB")).is_none(), "GSUB is gone");
    let charmap = font.charmap();
    assert_eq!(charmap.map('A'), Some(skrifa::GlyphId::new(2)), "a glyph with an outline keeps its character");
    assert_eq!(charmap.map(' '), Some(skrifa::GlyphId::new(1)), "a space keeps its empty glyph");
    assert_eq!(charmap.map('B'), None, "an emptied glyph's character goes");
    let post = font.post().unwrap();
    assert_eq!(post.glyph_name(GlyphId16::new(2)), Some("A.alt"));
    assert_eq!(post.glyph_name(GlyphId16::new(1)), Some("space"), "standard names stay");
    assert_eq!(post.glyph_name(GlyphId16::new(3)), Some(".notdef"), "an emptied glyph's name goes");
    assert!(font.glyf().is_ok() && font.loca(None).is_ok() && font.hmtx().is_ok());
    assert_eq!(render(&doc), before_page, "the page looks the same");

    // Once slimmed there is nothing more to take out.
    let again = optimize(&mut doc, &slim()).unwrap();
    assert_eq!(again.fonts_slimmed, 0, "{again:?}");
}

#[test]
fn without_a_to_unicode_map_the_font_keeps_its_cmap_and_names() {
    // One font using the program has no `/ToUnicode`: a reader may take its text from the cmap.
    let (mut doc, file) = document(|doc, file| vec![truetype(doc, file, true), truetype(doc, file, false)]);
    let before_page = render(&doc);
    let report = optimize(&mut doc, &slim()).unwrap();
    assert_eq!(report.fonts_slimmed, 1, "{report:?}");
    let after = program(&doc, file);
    let font = FontRef::new(&after).unwrap();
    assert!(font.table_data(Tag::new(b"GSUB")).is_none(), "GSUB still goes");
    assert_eq!(font.charmap().map('B'), Some(skrifa::GlyphId::new(3)), "the cmap stays whole");
    assert_eq!(font.post().unwrap().glyph_name(GlyphId16::new(3)), Some("B.alt"), "the names stay");
    assert_eq!(render(&doc), before_page);
}

/// Whether the program of `doc`'s fonts lost the map entry of its emptied glyph.
fn trims_the_maps(mut doc: Document, file: ObjRef) -> bool {
    let report = optimize(&mut doc, &slim()).unwrap();
    assert_eq!(report.fonts_slimmed, 1, "{report:?}");
    let after = program(&doc, file);
    FontRef::new(&after).unwrap().charmap().map('B').is_none()
}

/// Moves the font `f` out of its own object, for a test to write directly somewhere else.
fn taken(doc: &mut Document, f: ObjRef) -> Object {
    let obj = doc.get(f).as_ref().clone();
    doc.set(f, Object::Null);
    obj
}

/// A resource dictionary with `font` written directly in it.
fn direct_in_resources(font: Object) -> Object {
    let mut fonts = Dict::new();
    fonts.set(b"D".to_vec(), font);
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    Object::Dict(res)
}

#[test]
fn a_font_written_in_a_resource_dictionary_counts() {
    for to_unicode in [true, false] {
        let (doc, file) = document(|doc, file| {
            let direct = truetype(doc, file, to_unicode);
            let direct = taken(doc, direct);
            doc.add(direct_in_resources(direct));
            vec![truetype(doc, file, true)]
        });
        assert_eq!(trims_the_maps(doc, file), to_unicode);
    }
}

#[test]
fn a_descendant_written_in_its_type_0_font_counts() {
    let cases = [
        ("CIDFontType2", Some("Identity-H"), true),
        ("CIDFontType2", Some("Other"), false),
        ("CIDFontType2", None, false),
        ("Type1", Some("Identity-H"), false),
    ];
    for (subtype, to_unicode, trims) in cases {
        let (doc, file) = document(|doc, file| {
            let kid = truetype(doc, file, false);
            let Object::Dict(mut kid) = taken(doc, kid) else { panic!() };
            kid.set(b"Subtype".to_vec(), Object::name(subtype));
            let mut parent = Dict::new();
            parent.set(b"Type".to_vec(), Object::name("Font"));
            parent.set(b"Subtype".to_vec(), Object::name("Type0"));
            parent.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(kid)]));
            if let Some(name) = to_unicode {
                parent.set(b"ToUnicode".to_vec(), Object::name(name));
            }
            doc.add(Object::Dict(parent));
            vec![truetype(doc, file, true)]
        });
        assert_eq!(trims_the_maps(doc, file), trims, "{subtype} {to_unicode:?}");
    }
}

#[test]
fn a_to_unicode_no_reader_uses_counts_as_none() {
    let mut damaged = Stream::flate(Dict::new(), b"1 beginbfchar <41> <0041> endbfchar");
    damaged.raw = damaged.raw[..damaged.raw.len() / 2].to_vec().into();
    let maps = [
        Object::Null,
        Object::name("Identity-H"),
        Object::Stream(Stream::flate(Dict::new(), b"")),
        Object::Stream(Stream::flate(Dict::new(), b"begincmap endcmap")),
        Object::Stream(Stream::flate(Dict::new(), b"1 beginbfchar <41> <0041")),
        Object::Stream(damaged),
    ];
    for map in maps {
        let (doc, file) = document(|doc, file| {
            let f = truetype(doc, file, false);
            let entry = if let Object::Stream(_) = &map { Object::Ref(doc.add(map.clone())) } else { map.clone() };
            doc.update_dict(f, |d| d.set(b"ToUnicode".to_vec(), entry)).unwrap();
            vec![f]
        });
        assert!(!trims_the_maps(doc, file), "{map:?}");
    }
}

#[test]
fn a_simple_font_without_widths_keeps_the_cmap() {
    let (doc, file) = document(|doc, file| {
        let f = truetype(doc, file, true);
        doc.update_dict(f, |d| {
            d.remove(b"Widths");
        })
        .unwrap();
        vec![f]
    });
    assert!(!trims_the_maps(doc, file));
}

#[test]
fn a_damaged_font_program_stays_as_it_is() {
    let (mut doc, file) = document(|doc, file| vec![truetype(doc, file, true)]);
    let Object::Stream(s) = &*doc.get(file) else { panic!() };
    let mut d = s.dict.clone();
    d.remove(b"Length");
    // Cut short inside its tables: the directory names data past the end.
    let cut = subset_font()[..300].to_vec();
    doc.set(file, Object::Stream(Stream::flate(d, &cut)));
    let before = doc.get(file).clone();
    let report = optimize(&mut doc, &slim()).unwrap();
    assert_eq!(report.fonts_slimmed, 0, "{report:?}");
    assert_eq!(*doc.get(file), *before);
}
