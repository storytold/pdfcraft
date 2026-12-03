use super::*;
use crate::tests::part;
use crate::{Block, docx_with_fonts, docx_with_language};

/// A minimal TrueType program: `.notdef` and one triangle every character of `chars` maps to,
/// with the embedding permissions `fs_type` and the style bits `selection`.
fn program(chars: &str, fs_type: u16, selection: u16) -> Vec<u8> {
    let words = |v: &[u16]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    let mut head = words(&[1, 0, 1, 0, 0, 0]);
    head.extend_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head.extend(words(&[0, 1000]));
    head.extend_from_slice(&[0; 16]);
    head.extend(words(&[0, 0, 500, 700, 0, 8, 2, 0, 0]));
    tables.insert(*b"head", head);
    tables.insert(*b"hhea", words(&[1, 0, 800, 0xFF38, 0, 600, 0, 0, 500, 1, 0, 0, 0, 0, 0, 0, 0, 2]));
    tables.insert(*b"maxp", words(&[1, 0, 2, 3, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]));
    tables.insert(*b"hmtx", words(&[500, 0, 600, 0]));
    let mut os2 = vec![0u8; 96];
    os2[0..2].copy_from_slice(&4u16.to_be_bytes());
    os2[8..10].copy_from_slice(&fs_type.to_be_bytes());
    os2[62..64].copy_from_slice(&selection.to_be_bytes());
    tables.insert(*b"OS/2", os2);
    let mut glyph = words(&[1, 0, 0, 500, 700, 2, 0]);
    glyph.extend_from_slice(&[1, 1, 1]);
    glyph.extend(words(&[0, 500, 0xFF06, 0, 0, 700]));
    glyph.push(0);
    tables.insert(*b"glyf", glyph);
    tables.insert(*b"loca", words(&[0, 0, 15]));
    // A format 4 cmap, one segment per character.
    let mut cps: Vec<u16> = chars.chars().filter_map(|c| u16::try_from(u32::from(c)).ok()).collect();
    cps.sort_unstable();
    cps.dedup();
    let segs = cps.len() + 1;
    let mut f4 = words(&[4, (16 + segs * 8) as u16, 0, (segs * 2) as u16, 2, 0, 0]);
    cps.iter().chain(std::iter::once(&0xFFFF)).for_each(|c| f4.extend(words(&[*c])));
    f4.extend(words(&[0]));
    cps.iter().chain(std::iter::once(&0xFFFF)).for_each(|c| f4.extend(words(&[*c])));
    cps.iter().for_each(|c| f4.extend(words(&[1u16.wrapping_sub(*c)])));
    f4.extend(words(&[1]));
    (0..segs).for_each(|_| f4.extend(words(&[0])));
    let mut cmap = words(&[0, 1, 3, 1, 0, 12]);
    cmap.extend(f4);
    tables.insert(*b"cmap", cmap);
    // The table directory, each table at a four-byte boundary.
    let mut out = words(&[1, 0, tables.len() as u16, 0, 0, 0]);
    let mut at = 12 + 16 * tables.len();
    for (tag, t) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(at as u32).to_be_bytes());
        out.extend_from_slice(&(t.len() as u32).to_be_bytes());
        at += t.len().div_ceil(4) * 4;
    }
    for t in tables.values() {
        out.extend_from_slice(t);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    out
}

fn page(blocks: Vec<Block>) -> Page {
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

fn block(text: &str, font: &str, y: f64) -> Block {
    Block { text: text.into(), font: font.into(), size: 11.0, rect: [72.0, y, 300.0, y + 11.0], ..Block::default() }
}

fn font(base_font: &str, program: Vec<u8>) -> FontProgram {
    FontProgram { base_font: base_font.into(), program }
}

/// The names of a package's parts.
fn part_names(zip: &[u8]) -> Vec<String> {
    let at = |i: usize, n: usize| zip[i..i + n].iter().rev().fold(0usize, |v, b| v << 8 | *b as usize);
    let mut names = Vec::new();
    let mut i = 0;
    while zip[i..].starts_with(b"PK\x03\x04") {
        let (size, name_len) = (at(i + 18, 4), at(i + 26, 2));
        names.push(String::from_utf8_lossy(&zip[i + 30..i + 30 + name_len]).into_owned());
        i += 30 + name_len + size;
    }
    names
}

#[test]
fn a_font_word_lacks_is_embedded_under_its_face_name() {
    let pages = [page(vec![block("Health plan.", "ABCDEF+Synthetic-Light", 700.0)])];
    let programs = [font("ABCDEF+Synthetic-Light", program("Health plan.", 0, 0x0040))];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    assert_eq!(notes, [FontNote { font: "ABCDEF+Synthetic-Light".into(), embedded: Some("Synthetic Light".into()), reason: String::new() }]);
    let table = part(&zip, "word/fontTable.xml");
    let entry = table.split("<w:font ").find(|f| f.starts_with(r#"w:name="Synthetic Light""#)).unwrap_or_default();
    assert!(entry.contains(r#"<w:embedRegular r:id=""#) && entry.contains(r#"w:subsetted="1""#), "{table}");
    let key = entry.split(r#"w:fontKey=""#).nth(1).and_then(|k| k.split('"').next()).unwrap();
    assert!(key.len() == 38 && key.starts_with('{') && key.ends_with('}'), "{key}");
    // The document's other fonts keep their generic family, as craft-docx's own table names them.
    assert!(table.contains(r#"<w:font w:name="Arial"><w:family w:val="swiss"/><w:pitch w:val="variable"/></w:font>"#), "{table}");
    assert!(part(&zip, "word/_rels/fontTable.xml.rels").contains("relationships/font\""), "the table relates its font part");
    assert!(part(&zip, "[Content_Types].xml").contains("application/vnd.openxmlformats-officedocument.obfuscatedFont"));
    assert!(part_names(&zip).iter().any(|n| n.starts_with("word/fonts/") && n.ends_with(".odttf")));
    let settings = part(&zip, "word/settings.xml");
    assert!(settings.contains("<w:embedTrueTypeFonts/>") && settings.contains("<w:saveSubsetFonts/>"), "{settings}");
    assert!(part(&zip, "word/document.xml").contains(r#"w:ascii="Synthetic Light""#));
    // Read back as a reader does, the part un-obfuscated with the table's key is the font.
    let doc = craft_docx::read(&zip).unwrap();
    let fonts = craft_docx::embedded_fonts(&doc);
    assert_eq!(fonts.len(), 1);
    assert_eq!(fonts[0].name, "Synthetic Light");
    let face = pdfcraft_fonts::word::word_face(&programs[0].program, "Synthetic Light", true).unwrap();
    assert_eq!(fonts[0].data, face.bytes);
    assert_ne!(obfuscate(&face.bytes, &key_of(key)), face.bytes, "the part is obfuscated");
}

/// The obfuscation key of a GUID as a reader takes it (§17.8.3.3): its bytes, reversed.
fn key_of(guid: &str) -> [u8; 16] {
    let digits: Vec<u8> = guid.bytes().filter(|c| c.is_ascii_hexdigit()).collect();
    let mut key = [0u8; 16];
    for (i, pair) in digits.chunks(2).enumerate() {
        key[15 - i] = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    }
    key
}

#[test]
fn the_fonts_key_names_its_obfuscation() {
    let key: [u8; 16] = std::array::from_fn(|i| (i * 17 + 3) as u8);
    assert_eq!(key_of(&guid(&key)), key);
    let font: Vec<u8> = (0..40u8).collect();
    let hidden = obfuscate(&font, &key);
    assert_eq!(obfuscate(&hidden, &key), font);
    assert_eq!(hidden[32..], font[32..], "only the first 32 bytes are obfuscated");
}

#[test]
fn a_font_that_may_not_be_embedded_is_set_in_a_substitute_and_said_why() {
    let pages = [page(vec![block("Restricted text", "ABCDEF+Synthetic-Light", 700.0)])];
    for (fs_type, why) in [(0x0002, "restricts"), (0x0004, "preview and print"), (0x0200, "bitmaps"), (0x0100, "subsetting")] {
        let programs = [font("ABCDEF+Synthetic-Light", program("Restricted text", fs_type, 0x0040))];
        let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].embedded, None);
        assert!(notes[0].reason.contains(why), "{fs_type:#x}: {}", notes[0].reason);
        assert_eq!(zip, docx_with_language(&pages, "Plan", None), "{fs_type:#x}: the document is as without fonts");
    }
}

#[test]
fn every_font_word_lacks_and_does_not_get_is_listed() {
    let pages = [page(vec![
        block("Not embedded", "ABCDEF+Missing-Regular", 700.0),
        block("Short of glyphs", "ABCDEF+Short-Regular", 680.0),
        block("Arial text", "ABCDEF+Arial-BoldMT", 660.0),
    ])];
    let programs = [font("ABCDEF+Short-Regular", program("Shor", 0, 0x0040)), font("ABCDEF+Arial-BoldMT", program("Arial text", 0, 0x0020))];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    let reason = |f: &str| notes.iter().find(|n| n.font == f).map(|n| n.reason.as_str());
    assert_eq!(
        reason("ABCDEF+Missing-Regular"),
        Some("the PDF holds no TrueType program for it: none at all, or Type 1 or CFF outlines, which Word doesn't embed")
    );
    assert_eq!(reason("ABCDEF+Short-Regular"), Some("its program lacks glyphs for 7 of the characters of its text"));
    assert_eq!(reason("ABCDEF+Arial-BoldMT"), None, "Word has Arial: nothing to embed or say");
    assert_eq!(zip, docx_with_language(&pages, "Plan", None));
}

#[test]
fn a_font_word_lacks_is_listed_when_the_pdf_has_no_programs() {
    let pages = [page(vec![block("Not embedded", "ABCDEF+Missing-Regular", 700.0)])];
    let (_, notes) = docx_with_fonts(&pages, "Plan", None, &[], &[]);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].font, "ABCDEF+Missing-Regular");
    assert_eq!(notes[0].embedded, None);
}

#[test]
fn of_the_programs_a_font_name_holds_the_one_that_draws_its_text_is_embedded() {
    // A PDF may set one subset name in a simple and a composite font, each with its own glyphs.
    let pages = [page(vec![block("Split text", "ABCDEF+Split-Regular", 700.0)])];
    let programs = [font("ABCDEF+Split-Regular", program("plit", 0, 0x0040)), font("ABCDEF+Split-Regular", program("Split tex", 0, 0x0040))];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    let note = notes.iter().find(|n| n.font == "ABCDEF+Split-Regular").unwrap();
    assert_eq!(note.embedded.as_deref(), Some("Split"), "{}", note.reason);
    let fonts = craft_docx::embedded_fonts(&craft_docx::read(&zip).unwrap());
    assert_eq!(fonts.len(), 1);
    let face = pdfcraft_fonts::word::word_face(&programs[1].program, "Split", true).unwrap();
    assert_eq!(fonts[0].data, face.bytes, "the program that draws every character");
}

#[test]
fn a_font_split_across_programs_none_of_which_draws_its_text_is_embedded_merged() {
    // One face split across a simple and a composite font, each drawing part of the text.
    let pages = [page(vec![block("Split text", "ABCDEF+Split-Regular", 700.0)])];
    let programs = [font("ABCDEF+Split-Regular", program("Spl", 0, 0x0040)), font("ABCDEF+Split-Regular", program("it tex", 0, 0x0040))];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    let note = notes.iter().find(|n| n.font == "ABCDEF+Split-Regular").unwrap();
    assert_eq!(note.embedded.as_deref(), Some("Split"), "{}", note.reason);
    let fonts = craft_docx::embedded_fonts(&craft_docx::read(&zip).unwrap());
    assert_eq!(fonts.len(), 1);
    let merged = pdfcraft_fonts::word::merged_word_face(&[&programs[0].program, &programs[1].program], "Split", true).unwrap();
    assert_eq!(fonts[0].data, merged.bytes);
    assert!(pdfcraft_fonts::embedding::covers(&fonts[0].data, "Splittext"));
    // Programs that are not one face are not merged, and the note says why.
    let programs = [font("ABCDEF+Split-Regular", program("Spl", 0, 0x0040)), font("ABCDEF+Split-Regular", program("it tex", 8, 0x0040))];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    let note = notes.iter().find(|n| n.font == "ABCDEF+Split-Regular").unwrap();
    assert_eq!(note.embedded, None);
    assert_eq!(
        note.reason,
        "its program lacks glyphs for 3 of the characters of its text, and its programs can't be merged: their embedding permissions (fsType) differ"
    );
    assert_eq!(zip, docx_with_language(&pages, "Plan", None));
}

#[test]
fn a_run_asks_for_the_style_of_the_face_embedded_for_it() {
    // Semibold reads as bold, but the face is the regular slot of its own family: Word would
    // thicken it again.
    let semibold = Block { bold: true, ..block("Semibold heading", "ABCDEF+Synthetic-SemiBold", 700.0) };
    let programs = [font("ABCDEF+Synthetic-SemiBold", program("Semibold heading", 8, 0x0040))];
    let (zip, notes) = docx_with_fonts(&[page(vec![semibold.clone()])], "Plan", None, &programs, &[]);
    assert_eq!(notes[0].embedded.as_deref(), Some("Synthetic Semi Bold"));
    let xml = part(&zip, "word/document.xml");
    assert!(xml.contains(r#"w:ascii="Synthetic Semi Bold""#), "{xml}");
    assert!(!xml.contains("<w:b/>"), "{xml}");
    let (plain, _) = docx_with_fonts(&[page(vec![semibold])], "Plan", None, &[], &[]);
    assert!(part(&plain, "word/document.xml").contains("<w:b/>"), "without the font the run is bold");
    // A bold face fills the bold slot, and its runs stay bold.
    let bold = Block { bold: true, ..block("Bold text", "ABCDEF+Synthetic-Bold", 700.0) };
    let (zip, _) = docx_with_fonts(&[page(vec![bold])], "Plan", None, &[font("ABCDEF+Synthetic-Bold", program("Bold text", 0, 0x0020))], &[]);
    assert!(
        part(&zip, "word/fontTable.xml").contains(r#"<w:font w:name="Synthetic"><w:family w:val="swiss"/><w:pitch w:val="variable"/><w:embedBold "#)
    );
    assert!(part(&zip, "word/document.xml").contains("<w:b/>"));
}

/// A run the PDF marks bold though it is set in the regular program is set in the regular face
/// of its family, which has its glyphs, not the bold face embedded for other text.
#[test]
fn a_run_keeps_the_face_embedded_for_its_text() {
    let pages = [page(vec![
        Block { bold: true, ..block("Alpha", "ABCDEF+Synthetic-Regular", 700.0) },
        Block { bold: true, ..block("Beta", "ABCDEF+Synthetic-Bold", 680.0) },
    ])];
    let programs = [font("ABCDEF+Synthetic-Regular", program("Alpha", 0, 0x0040)), font("ABCDEF+Synthetic-Bold", program("Beta", 0, 0x0020))];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    assert!(notes.iter().all(|n| n.embedded.as_deref() == Some("Synthetic")), "{notes:?}");
    let xml = part(&zip, "word/document.xml");
    let para = |t: &str| xml.split("<w:p>").find(|p| p.contains(t)).unwrap_or_default().to_string();
    assert!(!para("Alpha").contains("<w:b/>"), "{xml}");
    assert!(para("Beta").contains("<w:b/>"), "{xml}");
}

#[test]
fn two_subsets_of_a_face_share_its_name_and_another_face_does_not_take_it() {
    let pages = [page(vec![
        block("First subset", "AAAAAA+Synthetic-Light", 700.0),
        block("First", "BBBBBB+Synthetic-Light", 680.0),
        block("Other face", "CCCCCC+Synthetic-Regular", 660.0),
    ])];
    let programs = [
        font("AAAAAA+Synthetic-Light", program("First subset", 0, 0x0040)),
        font("BBBBBB+Synthetic-Light", program("First", 0, 0x0040)),
        // Named Regular, so in the regular slot of "Synthetic", which no other face fills.
        font("CCCCCC+Synthetic-Regular", program("Other face", 0, 0x0040)),
    ];
    let (zip, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    let embedded = |f: &str| notes.iter().find(|n| n.font == f).and_then(|n| n.embedded.clone());
    assert_eq!(embedded("AAAAAA+Synthetic-Light").as_deref(), Some("Synthetic Light"));
    assert_eq!(embedded("BBBBBB+Synthetic-Light").as_deref(), Some("Synthetic Light"), "the first subset has its glyphs");
    assert_eq!(embedded("CCCCCC+Synthetic-Regular").as_deref(), Some("Synthetic"));
    assert_eq!(part_names(&zip).iter().filter(|n| n.ends_with(".odttf")).count(), 2);
    // A face of another name that would fill a slot taken already is not embedded.
    let pages = [page(vec![block("Face one", "AAAAAA+Synthetic-Regular", 700.0), block("Face two", "BBBBBB+Synthetic", 680.0)])];
    let programs = [font("AAAAAA+Synthetic-Regular", program("Face one", 0, 0x0040)), font("BBBBBB+Synthetic", program("Face two", 0, 0x0040))];
    let (_, notes) = docx_with_fonts(&pages, "Plan", None, &programs, &[]);
    let note = notes.iter().find(|n| n.font == "BBBBBB+Synthetic").unwrap();
    assert_eq!((note.embedded.as_deref(), note.reason.as_str()), (None, "another program is embedded as Synthetic"));
}

#[test]
fn hostile_programs_never_panic_the_export() {
    let pages = [page(vec![block("Text", "ABCDEF+Synthetic-Light", 700.0)])];
    let good = program("Text", 0, 0x0040);
    for len in (0..good.len()).step_by(7) {
        let programs = [font("ABCDEF+Synthetic-Light", good[..len].to_vec())];
        assert!(std::panic::catch_unwind(|| docx_with_fonts(&pages, "Plan", None, &programs, &[])).is_ok(), "{len} bytes");
    }
    for at in (0..good.len()).step_by(3) {
        let mut bad = good.clone();
        bad[at] ^= 0xA5;
        let programs = [font("ABCDEF+Synthetic-Light", bad)];
        assert!(std::panic::catch_unwind(|| docx_with_fonts(&pages, "Plan", None, &programs, &[])).is_ok(), "byte {at}");
    }
}

fn descriptor(base_font: &str, flags: u32, panose: Option<[u8; 10]>) -> FontDescriptor {
    FontDescriptor { base_font: base_font.into(), flags: Some(flags), panose }
}

/// A face Word lacks and the document doesn't embed is written in the substitute of the generic
/// family its descriptor's flags give: fixed pitch is Courier New, serifs Times New Roman, and a
/// Latin face without serifs Arial, whatever its name suggests. Flags that say Symbolic alone say
/// nothing of the face: its name decides.
#[test]
fn a_substitute_follows_the_descriptors_flags() {
    let written = |base: &str, flags: u32| {
        let (zip, _) = docx_with_fonts(&[page(vec![block("Some text", base, 700.0)])], "Plan", None, &[], &[descriptor(base, flags, None)]);
        let xml = part(&zip, "word/document.xml");
        xml.split(r#"w:ascii=""#).nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string()
    };
    assert_eq!(written("ABCDEF+Synthetic-Regular", SERIF | NONSYMBOLIC), "Times New Roman");
    assert_eq!(written("ABCDEF+Synthetic-Regular", FIXED_PITCH | NONSYMBOLIC), "Courier New");
    assert_eq!(written("ABCDEF+MinionPro-Regular", NONSYMBOLIC), "Arial");
    assert_eq!(written("ABCDEF+MinionPro-Regular", 4), "Times New Roman");
    assert_eq!(written("ABCDEF+Synthetic-Regular", 4), "Arial");
}

/// An embedded face's font table entry takes its generic family, pitch and PANOSE number from
/// its descriptor: a reader that can't use the embedded program picks its substitute by them.
#[test]
fn an_embedded_faces_table_entry_follows_its_descriptor() {
    let table = |flags: u32, panose: Option<[u8; 10]>| {
        let pages = [page(vec![block("Health plan.", "ABCDEF+Synthetic-Light", 700.0)])];
        let programs = [font("ABCDEF+Synthetic-Light", program("Health plan.", 0, 0x0040))];
        let (zip, _) = docx_with_fonts(&pages, "Plan", None, &programs, &[descriptor("ABCDEF+Synthetic-Light", flags, panose)]);
        let table = part(&zip, "word/fontTable.xml");
        table.split("<w:font ").find(|f| f.starts_with(r#"w:name="Synthetic Light""#)).unwrap_or_default().to_string()
    };
    let slab = table(SERIF | NONSYMBOLIC, Some([2, 0, 5, 3, 0, 0, 0, 2, 0, 4]));
    assert!(
        slab.contains(r#"<w:panose1 w:val="02000503000000020004"/><w:family w:val="roman"/><w:pitch w:val="variable"/><w:embedRegular "#),
        "{slab}"
    );
    let mono = table(FIXED_PITCH | NONSYMBOLIC, None);
    assert!(mono.contains(r#""><w:family w:val="modern"/><w:pitch w:val="fixed"/><w:embedRegular "#), "{mono}");
    let script = table(SCRIPT | NONSYMBOLIC, None);
    assert!(script.contains(r#"<w:family w:val="script"/>"#), "{script}");
    // Symbolic alone says nothing: the name decides, as before.
    assert!(table(4, None).contains(r#"<w:family w:val="swiss"/>"#));
}

/// The RTF export writes a face Word lacks in the substitute the Word export writes it in (here
/// in a table's cells, which name their fonts), and its font table gives that substitute the
/// family and pitch the descriptor's flags give (`\froman`, `\fswiss`, `\fmodern`; `\fprq1`
/// fixed, `\fprq2` variable), as RTF 1.9.1's font table has them; a face Word has keeps its name.
/// Symbolic flags alone leave the name to decide.
#[test]
fn rtf_writes_the_word_exports_substitute_with_its_family_and_pitch() {
    let fonts = [
        ("ABCDEF+Synthetic-Regular", SERIF | NONSYMBOLIC),
        ("ABCDEF+Typewriter-Regular", FIXED_PITCH | NONSYMBOLIC),
        ("ABCDEF+MinionPro-Regular", NONSYMBOLIC),
        ("ABCDEF+TimesNewRomanPSMT", SERIF | NONSYMBOLIC),
        ("ABCDEF+Unflagged-Regular", 4),
        ("ABCDEF+LucidaConsole", FIXED_PITCH | NONSYMBOLIC),
    ];
    let mut table = crate::tests::table_page();
    for (b, (base, _)) in table.blocks.iter_mut().zip(fonts) {
        b.font = base.to_string();
    }
    let pages = [table];
    let descriptors: Vec<FontDescriptor> = fonts.iter().map(|(base, flags)| descriptor(base, *flags, None)).collect();
    let (rtf, _) = crate::rtf_with_fonts(&pages, "Plan", &descriptors);
    let table = rtf.split(r"{\fonttbl").nth(1).and_then(|t| t.split("}\n").next()).unwrap_or_default().to_string();
    let entry =
        |name: &str| table.split(r"{\f").find(|e| e.ends_with(&format!(" {name};}}"))).map(|e| e.trim_start_matches(char::is_numeric).to_string());
    assert_eq!(entry("Times New Roman").as_deref(), Some(r"\froman\fcharset0\fprq2 Times New Roman;}"), "{table}");
    assert_eq!(entry("Courier New").as_deref(), Some(r"\fmodern\fcharset0\fprq1 Courier New;}"), "{table}");
    assert_eq!(entry("Arial").as_deref(), Some(r"\fswiss\fcharset0\fprq2 Arial;}"), "{table}");
    assert!(entry("Helvetica").is_none(), "the body's font is the Word export's: {table}");
    // A face Word has whose name tells no family is the one its flags give.
    assert_eq!(entry("Lucida Console").as_deref(), Some(r"\fmodern\fcharset0\fprq1 Lucida Console;}"), "{table}");
    for gone in ["Synthetic", "Typewriter", "Minion", "Unflagged"] {
        assert!(!rtf.contains(gone), "{gone} is written in its substitute: {table}");
    }
    // The faces are the Word export's.
    let (zip, _) = docx_with_fonts(&pages, "Plan", None, &[], &descriptors);
    let xml = part(&zip, "word/document.xml");
    let mut word: Vec<&str> = xml.split(r#"w:ascii=""#).skip(1).filter_map(|r| r.split('"').next()).collect();
    word.sort_unstable();
    word.dedup();
    assert_eq!(word, ["Arial", "Courier New", "Lucida Console", "Times New Roman"]);
}

/// The header's default font (`\deffN`) is the entry of the body's font, whatever number the
/// table gives it, replaced where the header has one and added where it has none; `\deflang` is
/// not a default font.
#[test]
fn the_rtf_default_font_is_the_body_fonts_entry() {
    let faces = HashMap::from([("Arial".to_string(), TableFace::named("Arial", false))]);
    let table = r"{\fonttbl{\f0\fswiss\fcharset0 Helvetica;}{\f1\fswiss\fcharset0 Arial;}}";
    let with = rewrite_rtf_fonts(&format!(r"{{\rtf1\ansi\deff0\deflang1033\uc1{table}}}"), &faces, "Arial").unwrap_or_default();
    assert!(
        with.starts_with(r"{\rtf1\ansi\deff1\deflang1033\uc1{\fonttbl{\f0\fswiss\fcharset0 Helvetica;}{\f1\fswiss\fcharset0\fprq2 Arial;}}"),
        "{with}"
    );
    let without = rewrite_rtf_fonts(&format!(r"{{\rtf1\ansi\deflang1033{table}}}"), &faces, "Arial").unwrap_or_default();
    assert!(without.starts_with(r"{\rtf1\ansi\deflang1033\deff1{\fonttbl"), "{without}");
    // A body font the table doesn't hold leaves the header as it is.
    let none = rewrite_rtf_fonts(&format!(r"{{\rtf1\ansi\deff0{table}}}"), &faces, "Calibri").unwrap_or_default();
    assert!(none.starts_with(r"{\rtf1\ansi\deff0{\fonttbl"), "{none}");
}
