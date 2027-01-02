//! A glyph only the redacted text showed leaves the TrueType program under a composite font.

use super::*;

/// A TrueType program of six glyphs: triangles, and 3 is drawn with 1 and 5. The first ones have the
/// `advances`, the others share the last of them. Its `cmap` maps "Q" to 3.
fn program(advances: &[u16]) -> Vec<u8> {
    let be = |words: &[i32]| words.iter().flat_map(|w| (*w as u16).to_be_bytes()).collect::<Vec<u8>>();
    let triangle = [be(&[1, 0, 0, 500, 500, 2, 0]), vec![1, 1, 1], be(&[0, 500, -500, 0, 0, 500]), vec![0]].concat();
    let both = be(&[-1, 0, 0, 500, 500, 0x22, 1, 0, 0x02, 5, 0]);
    let glyphs = [&triangle, &triangle, &triangle, &both, &triangle, &triangle];
    let mut loca = vec![0u32];
    loca.extend(glyphs.iter().scan(0, |at, g| {
        *at += g.len() as u32;
        Some(*at)
    }));
    let tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"cmap", be(&[0, 1, 1, 0, 0, 12, 6, 12, 0, 81, 1, 3])),
        (*b"glyf", glyphs.iter().flat_map(|g| g.iter().copied()).collect()),
        (*b"head", be(&[1, 0, 1, 0, 0, 0, 0x5F0F, 0x3CF5, 0, 1000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 500, 500, 0, 8, 2, 1, 0])),
        (*b"hhea", be(&[1, 0, 800, -200, 0, 500, 0, 0, 500, 1, 0, 0, 0, 0, 0, 0, 0, advances.len() as i32])),
        (*b"hmtx", [advances.iter().flat_map(|a| be(&[i32::from(*a), 0])).collect(), vec![0; 2 * (6 - advances.len())]].concat()),
        (*b"loca", loca.iter().flat_map(|o| o.to_be_bytes()).collect()),
        (*b"maxp", be(&[1, 0, 6, 3, 1, 6, 2, 1, 0, 0, 0, 0, 0, 0, 2, 1])),
        (*b"post", [be(&[2, 0]), vec![0; 28], be(&[6, 0, 258, 259, 260, 261, 262]), b"\x01K\x01E\x01Q\x01Z\x04tail".to_vec()].concat()),
    ];
    let mut out = [vec![0, 1, 0, 0], be(&[tables.len() as i32, 64, 2, 0])].concat();
    let mut at = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend([&tag[..], &[0; 4], &(at as u32).to_be_bytes(), &(data.len() as u32).to_be_bytes()].concat());
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in &tables {
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

/// The advances of .notdef, K, E, Q, Z and the part only Q is drawn with, as in a subset.
const ADVANCES: [u16; 6] = [500, 700, 600, 800, 650, 0];

const UNICODE: &str = "/ToUnicode 10 0 R";

/// The page shows glyphs 1 and 2 and, at y 150 under a mark, 3 and 4 of `program` in F1, and `more`
/// content after them. F2 and, written in place, F3 are simple fonts with the same program, and F5 is one
/// that names it as a `/FontFile3`. F4 is over F1's CIDFont and writes vertically, so `more` goes to page 2
/// when it uses F4. F1 and F4 have the entry
/// `unicode`, and their CIDFont the entry `gids`: object 10 is a ToUnicode map, and object 11 gives K for
/// the CID 1, E for 2, Q for 3 and 5, and Z for 4.
fn embedded(program: &[u8], more: &str, unicode: &str, gids: &str) -> Document {
    let mut doc = marked(program, more, unicode, gids);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    doc
}

/// [`embedded`] before the apply.
fn marked(program: &[u8], more: &str, unicode: &str, gids: &str) -> Document {
    let (more, second) = if more.contains("/F4") { ("", more) } else { (more, "") };
    let content = format!("BT /F1 10 Tf 20 250 Td <00010002> Tj 0 -100 Td <00030004> Tj ET {more}");
    let page = |content: u32| {
        let fonts = "/F1 5 0 R /F2 9 0 R /F3 << /Type /Font /Subtype /TrueType /FontDescriptor 7 0 R >> /F4 14 0 R /F5 15 0 R";
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {content} 0 R /Resources << /Font << {fonts} >> >> >>").into_bytes()
    };
    let composite = |encoding: &str| {
        format!("<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Some /Encoding /{encoding} /DescendantFonts [6 0 R] {unicode} >>").into_bytes()
    };
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 12 0 R] /Count 2 >>".to_vec(),
        page(4),
        stream("", content.as_bytes()),
        composite("Identity-H"),
        format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Some /FontDescriptor 7 0 R /DW 500 {gids} >>").into_bytes(),
        b"<< /Type /FontDescriptor /FontName /ABCDEF+Some /Flags 4 /FontFile2 8 0 R >>".to_vec(),
        stream("", program),
        b"<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Some /FirstChar 65 /LastChar 65 /Widths [500] /FontDescriptor 7 0 R >>".to_vec(),
        stream("", b"1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfchar <0001> <004B> endbfchar"),
        stream("", [0, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0, 3]),
        page(13),
        stream("", second.as_bytes()),
        composite("Identity-V"),
        b"<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Some /FirstChar 65 /LastChar 65 /Widths [500] /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+Some /Flags 4 /FontFile3 8 0 R >> >>".to_vec(),
    ]);
    mark(&mut doc, 0, &[[10.0, 140.0, 100.0, 165.0]], "");
    doc
}

/// Which of the glyphs 1 to 5 have an outline in the embedded program.
fn outlined(doc: &Document) -> Vec<usize> {
    let loca = table(doc, b"loca").unwrap();
    let offsets = loca.as_chunks::<4>().0;
    (1..=5).filter(|gid| offsets[*gid] != offsets[gid + 1]).collect()
}

/// The table `tag` of the embedded program.
fn table(doc: &Document, tag: &[u8]) -> Option<Vec<u8>> {
    let data = embedded_program(doc);
    place(&data, tag).map(|at| data[at].to_vec())
}

fn embedded_program(doc: &Document) -> Vec<u8> {
    let Object::Stream(s) = &*doc.get(ObjRef::new(8, 0)) else { panic!("no program") };
    doc.with_direct_parms(s).decoded().unwrap()
}

/// Where the table `tag` is in `program`.
fn place(program: &[u8], tag: &[u8]) -> Option<std::ops::Range<usize>> {
    let count = usize::from(u16::from_be_bytes([program[4], program[5]]));
    let record = program[12..12 + 16 * count].as_chunks::<16>().0.iter().find(|r| &r[..4] == tag)?;
    let number = |at: usize| u32::from_be_bytes(record[at..at + 4].try_into().unwrap()) as usize;
    Some(number(8)..number(8) + number(12))
}

/// Q and Z leave the program, and so does the part only Q is drawn with; K, which Q is drawn with
/// too, stays. Their advances and names go as well.
#[test]
fn glyphs_only_the_redacted_text_used_leave_the_program() {
    // Z and the part share Q's advance in the second program.
    for before in [&ADVANCES[..], &ADVANCES[..4]] {
        let doc = embedded(&program(before), "", UNICODE, "");
        assert_eq!(outlined(&doc), [1, 2]);
        let advances: Vec<u16> = table(&doc, b"hmtx").unwrap().as_chunks::<4>().0.iter().map(|m| u16::from_be_bytes([m[0], m[1]])).collect();
        assert_eq!(advances, [500, 700, 600, 0, 0, 0]);
        assert!(!table(&doc, b"post").unwrap().windows(2).any(|w| w == b"\x01Q"), "the glyph names");
        assert!(table(&doc, b"cmap").is_none(), "the map that names Q");
    }
}

/// Q is still shown: it stays with both of its parts, and only Z goes. Also when a map gives the
/// glyphs of the CIDs.
#[test]
fn a_glyph_still_shown_keeps_its_parts() {
    let doc = embedded(&program(&ADVANCES), "BT /F1 10 Tf 20 50 Td <0003> Tj ET", UNICODE, "");
    assert_eq!(outlined(&doc), [1, 2, 3, 5]);
    let doc = embedded(&program(&ADVANCES), "BT /F1 10 Tf 20 50 Td <0005> Tj ET", UNICODE, "/CIDToGIDMap 11 0 R");
    assert_eq!(outlined(&doc), [1, 2, 3, 5], "CID 5 still shows Q");
}

/// Q is still shown and Z has no outline, only an advance: it goes all the same.
#[test]
fn a_glyph_that_is_only_an_advance_leaves_the_program() {
    let mut program = program(&ADVANCES);
    let end = place(&program, b"loca").unwrap().end;
    program.copy_within(end - 12..end - 8, end - 8);
    let doc = embedded(&program, "BT /F1 10 Tf 20 50 Td <0003> Tj ET", UNICODE, "");
    let advances =
        |program: &[u8]| -> Vec<[u8; 2]> { program[place(program, b"hmtx").unwrap()].as_chunks::<4>().0.iter().map(|m| [m[0], m[1]]).collect() };
    let (before, mut after) = (advances(&program), advances(&embedded_program(&doc)));
    assert_eq!(after[4], [0; 2], "Z");
    after[4] = before[4];
    assert_eq!(after, before);
}

/// The `/CIDSet` loses the CIDs whose glyph left the program, here with one missing in it (2, E), and the
/// CID of a part that left with the glyph drawn with it (5, or 6 in a map). It stays when the program does,
/// and when it lists all CIDs up to its last.
#[test]
fn the_cid_set_lists_what_the_program_has() {
    let set = |bits: u8, more: &str, second: &str| {
        let mut doc = marked(&program(&ADVANCES), more, UNICODE, "");
        let set = doc.add(Object::Stream(pdfcraft_cos::Stream::from_raw(Dict::new(), vec![bits])));
        doc.update_dict(ObjRef::new(7, 0), |d| d.set(b"CIDSet".to_vec(), Object::Ref(set))).unwrap();
        if second == "a CIDFont of its own" {
            let own = doc.add((*doc.get(ObjRef::new(6, 0))).clone());
            let mut font = doc.get(ObjRef::new(5, 0)).as_dict().cloned().unwrap();
            font.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Ref(own)]));
            doc.set(ObjRef::new(9, 0), Object::Dict(font));
        }
        if second == "a map" {
            let gids = [0, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0, 0, 0, 5].to_vec();
            let gids = doc.add(Object::Stream(pdfcraft_cos::Stream::from_raw(Dict::new(), gids)));
            doc.update_dict(ObjRef::new(6, 0), |d| d.set(b"CIDToGIDMap".to_vec(), Object::Ref(gids))).unwrap();
        }
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let descriptor = doc.get(ObjRef::new(7, 0)).as_dict().cloned().unwrap();
        let Object::Stream(set) = &*doc.resolve(descriptor.get(b"CIDSet").unwrap()) else { panic!("no /CIDSet") };
        (outlined(&doc), set.decoded().unwrap())
    };
    assert_eq!(set(0b1101_1000, "", ""), (vec![1, 2], vec![0b1100_0000]));
    assert_eq!(set(0b1101_1100, "", ""), (vec![1, 2], vec![0b1100_0000]), "the part only Q is drawn with");
    assert_eq!(set(0b1101_1010, "", "a map"), (vec![1, 2], vec![0b1100_0000]), "the CID of that part");
    assert_eq!(set(0b1111_1000, "", ""), (vec![1, 2], vec![0b1111_1000]), "every CID to the last");
    let q = "BT /F2 10 Tf 20 50 Td <00010003> Tj ET";
    assert_eq!(set(0b1101_1000, q, "a CIDFont of its own"), (vec![1, 2, 3, 5], vec![0b1101_0000]), "Q is still shown");
    assert_eq!(set(0b1101_1100, q, "a CIDFont of its own"), (vec![1, 2, 3, 5], vec![0b1101_0100]), "with its part");
    assert_eq!(set(0b1101_1000, q, "a simple font"), (vec![1, 2, 3, 4, 5], vec![0b1101_1000]), "the program stays");
}

/// The other lists of a subset name the part only Q is drawn with too: it leaves them with Q and stays with
/// it. K leaves them when only the removed text showed it, also as a part of Q, which stays.
#[test]
fn a_part_is_in_the_lists_as_long_as_its_glyph() {
    let left = |gids: &[u8], more: &str| {
        let cids = 1..gids.len();
        let widths = cids.clone().map(|_| "500 ").collect::<String>();
        let mut doc = marked(&program(&ADVANCES), more, UNICODE, &format!("/W [1 [{widths}]] /CIDToGIDMap 11 0 R"));
        let texts = cids.clone().map(|cid| format!("<{cid:04X}> <{:04X}> ", 0x60 + cid)).collect::<String>();
        let map = format!("1 begincodespacerange <0000> <FFFF> endcodespacerange {} beginbfchar {texts}endbfchar", cids.len());
        for (at, data) in [(10, map.into_bytes()), (11, gids.iter().flat_map(|gid| [0, *gid]).collect())] {
            doc.set(ObjRef::new(at, 0), Object::Stream(pdfcraft_cos::Stream::from_raw(Dict::new(), data)));
        }
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let (widths, mapped, map) = super::composite_characters::lists(&doc);
        let texts: Vec<usize> = cids.filter(|cid| map.contains(&format!("<{cid:04X}>"))).collect();
        assert_eq!(widths.iter().map(|(cid, _)| *cid as usize).collect::<Vec<_>>(), texts, "/W and /ToUnicode");
        assert_eq!(mapped.iter().map(|(cid, _)| *cid).collect::<Vec<_>>(), texts, "/CIDToGIDMap and /ToUnicode");
        texts
    };
    assert_eq!(left(&[0, 1, 2, 3, 4, 5], ""), [1, 2]);
    assert_eq!(left(&[0, 1, 2, 3, 4, 5], "BT /F1 10 Tf 20 50 Td <0003> Tj ET"), [1, 2, 3, 5], "Q is still shown");
    assert_eq!(left(&[0, 2, 2, 1, 4, 3, 5], "BT /F1 10 Tf 20 50 Td <0005> Tj ET"), [1, 2, 5, 6], "K was shown by CID 3");
}

/// A program stays as it was when an empty glyph would point the removed ones out, when a font that can't
/// be judged uses it too, or when it is damaged.
#[test]
fn a_program_that_cannot_be_judged_is_left_alone() {
    // Glyph 5 alone is an outline no text needs once Q isn't drawn with it: a whole font.
    let without_part = |advances: &[u16]| {
        let mut program = program(advances);
        let both = program.windows(4).position(|w| w == [0, 0x02, 0, 5]).expect("the second part of Q");
        program[both + 3] = 1;
        program
    };
    assert_eq!(outlined(&embedded(&without_part(&ADVANCES), "", UNICODE, "")), [1, 2, 3, 4, 5], "a whole font");
    // The same, but glyph 5 has only an advance: the last two offsets are equal.
    let mut spaced = without_part(&[500, 700, 600, 800, 650, 300]);
    let end = place(&spaced, b"loca").unwrap().end;
    spaced.copy_within(end - 8..end - 4, end - 4);
    assert!(embedded_program(&embedded(&spaced, "", UNICODE, "")) == spaced, "a whole font by its advances");
    // The side bearings of the last two glyphs are missing.
    let mut short = program(&ADVANCES[..4]);
    let record = short.windows(4).position(|w| w == b"hmtx").unwrap();
    short[record + 15] -= 4;
    assert!(embedded_program(&embedded(&short, "", UNICODE, "")) == short, "a table that ends early");
    for (font, text) in [("F2", "(A)"), ("F3", "(A)"), ("F4", "<0001>"), ("F5", "(A)")] {
        let more = format!("BT /{font} 10 Tf 20 50 Td {text} Tj ET");
        assert_eq!(outlined(&embedded(&program(&ADVANCES), &more, UNICODE, "")), [1, 2, 3, 4, 5], "{font} uses it too");
    }
    for unicode in ["", "/ToUnicode 11 0 R"] {
        assert_eq!(outlined(&embedded(&program(&ADVANCES), "", unicode, "")), [1, 2, 3, 4, 5], "the cmap may be read: {unicode:?}");
    }
}
