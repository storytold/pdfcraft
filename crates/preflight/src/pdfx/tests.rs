use super::*;

/// A PDF of `objs` (object 1 is the catalog) with `trailer` added to its trailer dictionary.
fn pdf(objs: &[Vec<u8>], trailer: &str) -> Document {
    let mut out = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R {trailer} >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut s = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    s.extend_from_slice(data);
    s.extend_from_slice(b"\nendstream");
    s
}

/// An ICC profile header and tag table: `class` and `space` as ICC.1 spells them, and per
/// signature in `tags` an entry pointing at data of the type such a tag holds: for a transform,
/// a lookup table with two entries per curve and grid side, or a gamma curve.
fn icc(class: &[u8; 4], space: &[u8; 4], tags: &[&[u8; 4]]) -> Vec<u8> {
    let channels: usize = match space {
        b"GRAY" => 1,
        b"CMYK" => 4,
        _ => 3,
    };
    let data: Vec<Vec<u8>> = tags
        .iter()
        .map(|tag| match *tag {
            b"A2B0" | b"A2B1" | b"B2A0" | b"B2A1" => {
                let mut lut = b"mft2\0\0\0\0".to_vec();
                lut.extend_from_slice(&[channels as u8, 3, 2, 0]);
                lut.extend_from_slice(&[0; 36]);
                lut.extend_from_slice(&[0, 2, 0, 2]);
                lut.extend_from_slice(&vec![0; 2 * (2 * channels + 2usize.pow(channels as u32) * 3 + 2 * 3)]);
                lut
            }
            b"kTRC" => b"curv\0\0\0\0\0\0\0\x01\x02\x33".to_vec(),
            _ => b"desc\0\0\0\0\0\0\0\0\0\0\0\0".to_vec(),
        })
        .collect();
    let table_end = 132 + 12 * tags.len();
    let size = table_end + data.iter().map(Vec::len).sum::<usize>();
    let mut p = vec![0u8; 128];
    p[0..4].copy_from_slice(&(size as u32).to_be_bytes());
    p[8] = 2; // ICC v2
    p[12..16].copy_from_slice(class);
    p[16..20].copy_from_slice(space);
    p[20..24].copy_from_slice(b"XYZ ");
    p[36..40].copy_from_slice(b"acsp");
    p.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    let mut at = table_end;
    for (tag, data) in tags.iter().zip(&data) {
        p.extend_from_slice(*tag);
        p.extend_from_slice(&(at as u32).to_be_bytes());
        p.extend_from_slice(&(data.len() as u32).to_be_bytes());
        at += data.len();
    }
    p.extend(data.concat());
    p
}

const ID: &str = "/ID [<00112233445566778899AABBCCDDEEFF> <00112233445566778899AABBCCDDEEFF>]";

/// One page that conforms to `level`: CMYK content, an embedded font, a CMYK printer profile as
/// the PDF/X output intent, a TrimBox inside a BleedBox inside the MediaBox. Each test changes
/// one part of it. Objects from 11 on are `extra`.
#[derive(Clone)]
struct Fixture {
    level: Level,
    /// The document information's entries.
    info: String,
    id: &'static str,
    /// The catalog's /Metadata entry.
    metadata: String,
    catalog: String,
    /// The catalog's /OutputIntents.
    intents: String,
    /// Object 7, the output intent.
    intent: String,
    /// Object 10, the output intent's profile: its dictionary and its bytes.
    profile_dict: String,
    profile: Vec<u8>,
    xmp: String,
    boxes: String,
    page: String,
    resources: String,
    content: String,
    /// Object 5, the font.
    font: String,
    extra: Vec<Vec<u8>>,
}

fn xmp(version: &str, extra: &str) -> String {
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmlns:xmpMM=\"http://ns.adobe.com/xap/1.0/mm/\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:pdfxid=\"http://www.npes.org/pdfx/ns/id/\">\
         <pdfxid:GTS_PDFXVersion>{version}</pdfxid:GTS_PDFXVersion>{extra}</rdf:Description></rdf:RDF></x:xmpmeta>"
    )
}

const XMP_FIELDS: [&str; 7] = [
    "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Proof</rdf:li></rdf:Alt></dc:title>",
    "<xmp:CreateDate>2026-10-15T09:00:00Z</xmp:CreateDate>",
    "<xmp:ModifyDate>2026-10-15T09:00:00Z</xmp:ModifyDate>",
    "<xmpMM:DocumentID>uuid:6f1d1c4e-0000-4000-8000-000000000001</xmpMM:DocumentID>",
    "<xmpMM:VersionID>1</xmpMM:VersionID>",
    "<xmpMM:RenditionClass>default</xmpMM:RenditionClass>",
    "<pdf:Trapped>False</pdf:Trapped>",
];

impl Fixture {
    fn new(level: Level) -> Fixture {
        let conformance = if level == Level::X1a2001 { " /GTS_PDFXConformance (PDF/X-1a:2001)" } else { "" };
        Fixture {
            level,
            info: format!("/Title (Proof) /GTS_PDFXVersion ({}){conformance} /Trapped /False", level.version_key()),
            id: ID,
            metadata: "/Metadata 8 0 R".into(),
            catalog: String::new(),
            intents: "[7 0 R]".into(),
            intent: "<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (FOGRA39) /RegistryName (http://www.color.org) \
                     /Info (Coated FOGRA39) /DestOutputProfile 10 0 R >>"
                .into(),
            profile_dict: "/N 4".into(),
            profile: icc(b"prtr", b"CMYK", &[b"desc", b"A2B1"]),
            xmp: xmp(level.version_key(), &XMP_FIELDS.concat()),
            boxes: "/MediaBox [0 0 620 820] /BleedBox [1 1 619 819] /TrimBox [10 10 610 810]".into(),
            page: String::new(),
            resources: String::new(),
            content: "0 0 0 1 k 10 10 100 100 re f BT /F1 12 Tf 20 20 Td (Proof) Tj ET".into(),
            font: "<< /Type /Font /Subtype /TrueType /BaseFont /Sans /FirstChar 32 /LastChar 126 /FontDescriptor 6 0 R >>".into(),
            extra: Vec::new(),
        }
    }

    fn doc(&self) -> Document {
        let mut objs = vec![
            format!("<< /Type /Catalog /Pages 2 0 R /OutputIntents {} {} {} >>", self.intents, self.metadata, self.catalog).into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R {} /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {} >> {} >>",
                self.boxes, self.resources, self.page
            )
            .into_bytes(),
            stream("", self.content.as_bytes()),
            self.font.clone().into_bytes(),
            b"<< /Type /FontDescriptor /FontName /Sans /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 \
              /CapHeight 700 /StemV 80 /FontFile2 9 0 R >>"
                .to_vec(),
            self.intent.clone().into_bytes(),
            stream("/Type /Metadata /Subtype /XML", self.xmp.as_bytes()),
            stream("/Length1 4", b"true"),
            stream(&self.profile_dict, &self.profile),
        ];
        objs.extend(self.extra.iter().cloned());
        pdf(&objs, &format!("/Info << {} >> {}", self.info, self.id))
    }
}

/// What `verify` finds, each finding checked against the wordings an interface translates.
fn findings(doc: &Document, level: Level) -> Vec<Finding> {
    let found = verify(doc, level);
    for f in &found {
        assert!(WORDINGS.contains(&f.pattern), "{:?} is not in WORDINGS", f.pattern);
        assert_eq!(f.said(&crate::in_english), f.message);
        assert!(f.rule.starts_with("pdfx.") && !f.clause.is_empty());
    }
    found
}

/// The finding with `pattern`, which must be there, and every finding of `rule`.
#[track_caller]
fn only(fixture: &Fixture, rule: &str, pattern: &str) -> Finding {
    let level = fixture.level;
    let found = findings(&fixture.doc(), level);
    assert!(found.iter().all(|f| f.rule == rule), "{}: expected only {rule}: {found:#?}", level.label());
    found.into_iter().find(|f| f.pattern == pattern).unwrap_or_else(|| panic!("{}: no {pattern:?}", level.label()))
}

/// The findings of one rule.
fn only_rule(fixture: &Fixture, rule: &str) -> Vec<Finding> {
    findings(&fixture.doc(), fixture.level).into_iter().filter(|f| f.rule == rule).collect()
}

#[track_caller]
fn clean(fixture: &Fixture) {
    let found = findings(&fixture.doc(), fixture.level);
    assert!(found.is_empty(), "{}: {found:#?}", fixture.level.label());
}

#[test]
fn each_level_accepts_a_conforming_page() {
    for level in Level::ALL {
        clean(&Fixture::new(level));
        let doc = Fixture::new(level).doc();
        assert_eq!(declared(&doc), Some(level));
        // The Standards panel names the level, PDF/X-1a:2001 by its conformance level.
        assert_eq!(crate::declared(&doc).pdfx.as_deref(), Some(level.label()));
    }
}

#[test]
fn levels_read_their_ids_and_labels() {
    for level in Level::ALL {
        assert_eq!(Level::from_id(level.label()), Some(level));
        assert!(level.standard().starts_with("ISO 15930-"));
    }
    assert_eq!(Level::from_id("x1a"), Some(Level::X1a2003));
    assert_eq!(Level::from_id("X3"), Some(Level::X3_2003));
    assert_eq!(Level::from_id("x1a2001"), Some(Level::X1a2001));
    assert_eq!(Level::from_id("pdfx-4"), Some(Level::X4));
    assert_eq!(Level::from_id("x5"), None);
    assert_eq!(Level::from_version("PDF/X-3:2002"), Some(Level::X3_2002));
}

#[test]
fn identification_names_the_level() {
    // PDF/X-1a and -3 identify themselves in the document information.
    let mut f = Fixture::new(Level::X1a2003);
    f.info = "/Trapped /False /GTS_PDFXVersion (PDF/X-3:2003)".into();
    let found = only(&f, "pdfx.identification", "The document information doesn't identify the file as {}");
    assert_eq!(found.value.as_deref(), Some("PDF/X-1a:2003"));
    f.info = "/Trapped /False".into();
    only(&f, "pdfx.identification", "The document information doesn't identify the file as {}");
    // PDF/X-1a:2001 is a conformance level of PDF/X-1:2001, and says which.
    let mut f = Fixture::new(Level::X1a2001);
    f.info = f.info.replace("/GTS_PDFXConformance (PDF/X-1a:2001)", "");
    only(&f, "pdfx.identification", "The document information doesn't identify the file as {}");
    assert_eq!(declared(&f.doc()), None, "PDF/X-1:2001 without a conformance level");
    // PDF/X-4 identifies itself in its metadata, and the document information may not disagree.
    let mut f = Fixture::new(Level::X4);
    f.xmp = xmp("PDF/X-3:2003", &XMP_FIELDS.concat());
    only(&f, "pdfx.identification", "The metadata doesn't identify the file as {}");
    let mut f = Fixture::new(Level::X4);
    f.info = f.info.replace("(PDF/X-4)", "(PDF/X-3:2003)");
    only(&f, "pdfx.identification", "The document information and the metadata name different PDF/X versions");
    let mut f = Fixture::new(Level::X4);
    f.metadata = String::new();
    f.info = "/Trapped /False".into();
    only(&f, "pdfx.identification", "The document has no XMP metadata");
}

#[test]
fn pdfx4_metadata_has_its_title_dates_and_identity() {
    for (i, field) in XMP_FIELDS.iter().enumerate().take(6) {
        let mut f = Fixture::new(Level::X4);
        let mut fields = XMP_FIELDS.to_vec();
        fields.remove(i);
        f.xmp = xmp("PDF/X-4", &fields.concat());
        let found = only(&f, "pdfx.metadata", "The metadata has no {}");
        let property = found.value.unwrap();
        assert!(field.contains(&format!("<{property}>")), "{property} for {field}");
    }
    // Older packets spell the XMP schemas `xap`.
    let mut f = Fixture::new(Level::X4);
    f.xmp = f.xmp.replace("xmp:", "xap:").replace("xmpMM:", "xapMM:").replace("xmlns:xmp=", "xmlns:xap=").replace("xmlns:xmpMM=", "xmlns:xapMM=");
    assert!(crate::xmp::parse(&f.xmp).is_some(), "the packet must stay well-formed: {}", f.xmp);
    clean(&f);
    // A property is found by its namespace, whatever prefix the packet binds to it.
    let mut f = Fixture::new(Level::X4);
    f.xmp = f
        .xmp
        .replace("xmp:", "t:")
        .replace("xmpMM:", "mm:")
        .replace("dc:", "d:")
        .replace("xmlns:xmp=", "xmlns:t=")
        .replace("xmlns:xmpMM=", "xmlns:mm=")
        .replace("xmlns:dc=", "xmlns:d=");
    assert!(crate::xmp::parse(&f.xmp).is_some(), "the packet must stay well-formed: {}", f.xmp);
    clean(&f);
    // and only by its namespace: the right prefix bound to another namespace isn't the property.
    let mut f = Fixture::new(Level::X4);
    f.xmp = f.xmp.replace("xmlns:xmpMM=\"http://ns.adobe.com/xap/1.0/mm/\"", "xmlns:xmpMM=\"http://example.com/other/\"");
    assert_eq!(only_rule(&f, "pdfx.metadata").len(), 3, "the three xmpMM properties are missing");
    // An empty title is no title.
    let mut f = Fixture::new(Level::X4);
    f.xmp = f.xmp.replace(">Proof<", "><");
    assert_eq!(only(&f, "pdfx.metadata", "The metadata has no {}").value.as_deref(), Some("dc:title"));
    // The other levels don't ask for it.
    let mut f = Fixture::new(Level::X3_2003);
    f.xmp = xmp("PDF/X-3:2003", "");
    clean(&f);
}

#[test]
fn the_trailer_has_a_document_id() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.id = "";
        only(&f, "pdfx.trailer-id", "The file trailer has no document ID");
        f.id = "/ID [<00112233>]";
        only(&f, "pdfx.trailer-id", "The file trailer has no document ID");
    }
}

#[test]
fn trapped_is_true_or_false() {
    let mut f = Fixture::new(Level::X1a2003);
    f.info = f.info.replace("/Trapped /False", "");
    only(&f, "pdfx.trapped", "The document doesn't say whether it is trapped (Trapped)");
    for (written, shown) in [("/Unknown", "/Unknown"), ("true", "true"), ("(True)", "(True)")] {
        f.info = format!("/GTS_PDFXVersion (PDF/X-1a:2003) /Trapped {written}");
        let found = only(&f, "pdfx.trapped", "Trapped is {}, but it must be /True or /False");
        assert_eq!(found.value.as_deref(), Some(shown));
    }
    f.info = "/GTS_PDFXVersion (PDF/X-1a:2003) /Trapped /True".into();
    clean(&f);
    // PDF/X-4 may say it in its metadata alone; where both say it they agree.
    let mut f = Fixture::new(Level::X4);
    f.info = "/GTS_PDFXVersion (PDF/X-4)".into();
    clean(&f);
    f.xmp = f.xmp.replace("<pdf:Trapped>False", "<pdf:Trapped>Unknown");
    assert_eq!(only(&f, "pdfx.trapped", "Trapped is {}, but it must be /True or /False").value.as_deref(), Some("Unknown"));
    let mut f = Fixture::new(Level::X4);
    f.info = f.info.replace("/Trapped /False", "/Trapped /True");
    only(&f, "pdfx.trapped", "The Trapped key and the metadata's pdf:Trapped disagree");
    let mut f = Fixture::new(Level::X4);
    f.info = "/GTS_PDFXVersion (PDF/X-4)".into();
    f.xmp = f.xmp.replace("<pdf:Trapped>False</pdf:Trapped>", "");
    only(&f, "pdfx.trapped", "The document doesn't say whether it is trapped (Trapped)");
}

#[test]
fn an_encrypted_file_is_not_pdfx() {
    for level in Level::ALL {
        let mut doc = Fixture::new(level).doc();
        doc.trailer_mut().set(b"Encrypt".to_vec(), Object::Ref(ObjRef::new(11, 0)));
        let found = findings(&doc, level);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!((found[0].rule, found[0].pattern), ("pdfx.encryption", "The document is encrypted"));
    }
}

#[test]
fn there_is_one_pdfx_output_intent() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.intents = "[]".into();
        only(&f, "pdfx.output-intent", "There is no PDF/X output intent (GTS_PDFX)");
        f.intents = "[<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier (sRGB) >>]".into();
        only(&f, "pdfx.output-intent", "There is no PDF/X output intent (GTS_PDFX)");
        f.intents = "[7 0 R << /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Other) /DestOutputProfile 10 0 R >>]".into();
        only(&f, "pdfx.output-intent", "There is more than one PDF/X output intent");
        let mut f = Fixture::new(level);
        f.intent = f.intent.replace("/OutputConditionIdentifier (FOGRA39)", "");
        assert_eq!(only(&f, "pdfx.output-intent", "The PDF/X output intent has no OutputConditionIdentifier").object, Some(7));
    }
}

#[test]
fn the_output_intent_embeds_its_profile_or_names_a_registered_one() {
    let without = |level: Level, registry: bool| {
        let mut f = Fixture::new(level);
        f.intent = f.intent.replace("/DestOutputProfile 10 0 R", "");
        if !registry {
            f.intent = f.intent.replace("/RegistryName (http://www.color.org)", "");
        }
        f
    };
    // PDF/X-4 always embeds it.
    only(&without(Level::X4, true), "pdfx.output-intent", "The PDF/X output intent has no embedded profile (DestOutputProfile)");
    for level in [Level::X1a2001, Level::X1a2003, Level::X3_2002, Level::X3_2003] {
        // A characterization in the ICC registry stands in for it (CGATS notes 3.3, 5.1).
        clean(&without(level, true));
        only(
            &without(level, false),
            "pdfx.output-intent",
            "The PDF/X output intent has neither an embedded profile nor a characterization in the ICC registry",
        );
    }
    // The registry is the host color.org (or one of its subdomains), not a name that contains it.
    for (name, registered) in [
        ("https://www.color.org/", true),
        ("http://color.org", true),
        ("www.color.org", true),
        ("http://color.org.example.com", false),
        ("http://evilcolor.org", false),
        ("http://example.com/color.org", false),
        ("http://www.color.org@example.com/", false),
    ] {
        let mut f = without(Level::X3_2003, true);
        f.intent = f.intent.replace("http://www.color.org", name);
        let found = only_rule(&f, "pdfx.output-intent");
        assert_eq!(found.is_empty(), registered, "{name}: {found:?}");
    }
    // Unless PDF/X-3 content uses device-independent colour.
    let mut f = without(Level::X3_2003, true);
    f.resources = "/ColorSpace << /CS0 [/ICCBased 10 0 R] >>".into();
    only(&f, "pdfx.output-intent", "Device-independent colour is used, so the output intent needs an embedded profile");
}

#[test]
fn the_output_profile_is_a_printer_profile_the_level_allows() {
    let with = |level: Level, n: u8, profile: Vec<u8>, content: &str| {
        let mut f = Fixture::new(level);
        f.profile_dict = format!("/N {n}");
        f.profile = profile;
        f.content = content.into();
        f
    };
    let cmyk = "0 0 0 1 k 0 0 10 10 re f";
    for level in Level::ALL {
        let found =
            only(&with(level, 4, b"not a profile".to_vec(), cmyk), "pdfx.output-profile", "The output intent's profile isn't a valid ICC profile");
        assert_eq!(found.object, Some(10));
        // A tag count the profile can't hold.
        let mut damaged = icc(b"prtr", b"CMYK", &[b"A2B1"]);
        damaged[128..132].copy_from_slice(&u32::MAX.to_be_bytes());
        only(&with(level, 4, damaged, cmyk), "pdfx.output-profile", "The output intent's profile isn't a valid ICC profile");
        only(
            &with(level, 4, icc(b"mntr", b"CMYK", &[b"A2B1"]), cmyk),
            "pdfx.output-profile",
            "The output intent's profile isn't an output (printer) profile",
        );
        only(
            &with(level, 3, icc(b"prtr", b"CMYK", &[b"A2B1"]), cmyk),
            "pdfx.output-profile",
            "The output intent's profile has /N {}, which doesn't match its colour space",
        );
        only(
            &with(level, 4, icc(b"prtr", b"CMYK", &[b"desc", b"B2A1"]), cmyk),
            "pdfx.output-profile",
            "The output intent's profile has no device-to-PCS transform (AToB1 or grayTRC)",
        );
    }
    // PDF/X-1a prints on CMYK; PDF/X-3 and -4 on gray, RGB or CMYK.
    for level in [Level::X1a2001, Level::X1a2003] {
        let found = only(
            &with(level, 3, icc(b"prtr", b"RGB ", &[b"A2B1"]), cmyk),
            "pdfx.output-profile",
            "The output intent's profile describes {} colour, but PDF/X-1a needs a CMYK printing condition",
        );
        assert_eq!(found.value.as_deref(), Some("RGB"));
    }
    for level in [Level::X3_2002, Level::X3_2003, Level::X4] {
        clean(&with(level, 3, icc(b"prtr", b"RGB ", &[b"A2B1"]), "1 0 0 rg 0 0 10 10 re f"));
        clean(&with(level, 1, icc(b"prtr", b"GRAY", &[b"kTRC"]), "0.5 g 0 0 10 10 re f"));
        let found = only(
            &with(level, 3, icc(b"prtr", b"Lab ", &[b"A2B1"]), cmyk),
            "pdfx.output-profile",
            "The output intent's profile describes {} colour; it must be gray, RGB or CMYK",
        );
        assert_eq!(found.value.as_deref(), Some("Lab"));
    }
}

/// The output profile is decoded within a size cap: one that inflates past it is reported as no
/// valid profile instead of being decoded whole.
#[test]
fn the_output_profile_is_decoded_within_a_size_cap() {
    for (size, valid) in [(4096, true), (crate::MAX_ICC_PROFILE + 1, false)] {
        let mut profile = icc(b"prtr", b"CMYK", &[b"desc", b"A2B1"]);
        profile.resize(size, 0);
        let mut dict = Dict::new();
        dict.set(b"N".to_vec(), Object::Int(4));
        let mut doc = Fixture::new(Level::X4).doc();
        doc.set(ObjRef::new(10, 0), Object::Stream(pdfcraft_cos::Stream::flate(dict, &profile)));
        let found = findings(&doc, Level::X4);
        if valid {
            assert!(found.is_empty(), "a {size}-byte profile: {found:#?}");
        } else {
            assert!(
                found.iter().any(|f| f.pattern == "The output intent's profile isn't a valid ICC profile" && f.object == Some(10)),
                "a {size}-byte profile: {found:#?}"
            );
        }
    }
}

#[test]
fn page_boxes_nest() {
    let boxes = |level: Level, boxes: &str| {
        let mut f = Fixture::new(level);
        f.boxes = boxes.into();
        f
    };
    for level in Level::ALL {
        let page = only(&boxes(level, "/MediaBox [0 0 620 820]"), "pdfx.page-boxes", "The page has neither a TrimBox nor an ArtBox");
        assert_eq!((page.page, page.object), (Some(0), Some(3)));
        only(
            &boxes(level, "/MediaBox [0 0 620 820] /TrimBox [10 10 610 810] /ArtBox [10 10 610 810]"),
            "pdfx.page-boxes",
            "The page has both a TrimBox and an ArtBox",
        );
        // An ArtBox alone does, and the corners may come in any order.
        clean(&boxes(level, "/MediaBox [620 820 0 0] /BleedBox [1 1 619 819] /ArtBox [610 810 10 10]"));
        // Within the BleedBox, the CropBox and the MediaBox.
        let found = only(
            &boxes(level, "/MediaBox [0 0 620 820] /BleedBox [5 5 615 815] /TrimBox [0 0 610 810]"),
            "pdfx.page-boxes",
            "The {} extends beyond the BleedBox",
        );
        assert_eq!(found.value.as_deref(), Some("TrimBox"));
        only(
            &boxes(level, "/MediaBox [0 0 620 820] /CropBox [20 20 600 800] /ArtBox [10 10 610 810]"),
            "pdfx.page-boxes",
            "The {} extends beyond the CropBox",
        );
        only(&boxes(level, "/MediaBox [0 0 620 820] /TrimBox [10 10 630 810]"), "pdfx.page-boxes", "The {} extends beyond the MediaBox");
        let found = only(
            &boxes(level, "/MediaBox [0 0 620 820] /BleedBox [-5 -5 619 819] /TrimBox [10 10 610 810]"),
            "pdfx.page-boxes",
            "The {} extends beyond the MediaBox",
        );
        assert_eq!(found.value.as_deref(), Some("BleedBox"));
        // A writer's rounding is not a box out of place.
        clean(&boxes(level, "/MediaBox [0 0 620 820] /BleedBox [1 1 619 819] /TrimBox [0.999 10 610.004 810]"));
        only(&boxes(level, "/TrimBox [10 10 610 810]"), "pdfx.page-boxes", "The page has no valid MediaBox");
        only(&boxes(level, "/MediaBox [0 0 620] /TrimBox [10 10 610 810]"), "pdfx.page-boxes", "The page has no valid MediaBox");
    }
}

#[test]
fn annotations_stay_outside_the_bleed() {
    let annotated = |level: Level, annot: &str| {
        let mut f = Fixture::new(level);
        f.page = "/Annots [11 0 R]".into();
        f.extra = vec![annot.as_bytes().to_vec()];
        f
    };
    for level in Level::ALL {
        let found = only(
            &annotated(level, "<< /Type /Annot /Subtype /Text /Rect [100 100 120 120] /F 4 >>"),
            "pdfx.annotations",
            "A {} annotation lies within the BleedBox",
        );
        assert_eq!((found.value.as_deref(), found.page, found.object), (Some("Text"), Some(0), Some(11)));
        // Between the BleedBox and the MediaBox, or off the page, is outside.
        clean(&annotated(level, "<< /Type /Annot /Subtype /Text /Rect [0 0 0.9 0.9] /F 4 >>"));
        clean(&annotated(level, "<< /Type /Annot /Subtype /Link /Rect [700 700 720 720] >>"));
        // A printer mark may be in the bleed, but not in the TrimBox.
        clean(&annotated(level, "<< /Type /Annot /Subtype /PrinterMark /Rect [2 2 9 9] /F 4 >>"));
        only(
            &annotated(level, "<< /Type /Annot /Subtype /PrinterMark /Rect [5 5 20 20] /F 4 >>"),
            "pdfx.annotations",
            "A PrinterMark annotation overlaps the TrimBox or ArtBox",
        );
        // Pop-ups, trap networks and annotations with no area draw nothing of their own.
        clean(&annotated(level, "<< /Type /Annot /Subtype /Popup /Rect [100 100 300 200] >>"));
        clean(&annotated(level, "<< /Type /Annot /Subtype /TrapNet /Rect [0 0 620 820] /F 4 >>"));
        clean(&annotated(level, "<< /Type /Annot /Subtype /Link /Rect [100 100 100 120] >>"));
    }
    // Without a BleedBox the bleed is the CropBox.
    let mut f = annotated(Level::X4, "<< /Type /Annot /Subtype /Widget /Rect [605 400 615 410] >>");
    f.boxes = "/MediaBox [0 0 620 820] /CropBox [0 0 620 820] /TrimBox [10 10 600 810]".into();
    only(&f, "pdfx.annotations", "A {} annotation lies within the BleedBox");
}

#[test]
fn fonts_are_embedded() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into();
        let found = only(&f, "pdfx.fonts", "The font {} isn't embedded");
        assert_eq!((found.value.as_deref(), found.object), (Some("Helvetica"), Some(5)));
    }
}

#[test]
fn no_lzw_and_no_jbig2_before_pdfx4() {
    let image = |filter: &str| {
        stream(&format!("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter {filter}"), b"\x80")
    };
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.extra = vec![image("[/LZWDecode]")];
        assert_eq!(only(&f, "pdfx.compression", "A stream uses LZW compression").object, Some(11));
        f.extra = vec![image("/JBIG2Decode")];
        if level == Level::X4 {
            clean(&f);
        } else {
            only(&f, "pdfx.compression", "A stream uses JBIG2 compression");
        }
    }
}

#[test]
fn everything_is_in_the_file() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.extra = vec![b"<< /F (picture.tif) /Length 0 >>\nstream\n\nendstream".to_vec()];
        only(&f, "pdfx.external-content", "A stream refers to an external file");
        f.extra = vec![stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Ref << /F (ad.pdf) /Page 0 >>", b"")];
        only(&f, "pdfx.external-content", "A form XObject refers to a page of another file (reference XObject)");
        f.extra = vec![stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /OPI << /2.0 << /Type /OPI /Version 2.0 /F (hires.tif) >> >>",
            b"\0",
        )];
        only(&f, "pdfx.external-content", "An image or form has OPI information");
    }
}

#[test]
fn no_postscript() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.extra = vec![stream("/Type /XObject /Subtype /PS", b"showpage")];
        only(&f, "pdfx.postscript", "PostScript XObjects aren't allowed");
        f.extra = vec![stream("/Type /XObject /Subtype /Form /Subtype2 /PS /BBox [0 0 1 1]", b"")];
        only(&f, "pdfx.postscript", "PostScript XObjects aren't allowed");
    }
}

#[test]
fn no_javascript() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.catalog = "/Names << /JavaScript << /Names [(init) 11 0 R] >> >>".into();
        f.extra = vec![b"<< /Type /Action /S /JavaScript /JS (this.print()) >>".to_vec()];
        let found = findings(&f.doc(), level);
        assert!(found.iter().all(|x| x.rule == "pdfx.javascript"), "{found:#?}");
        assert!(found.iter().any(|x| x.pattern == "The document has document-level JavaScript"));
        assert!(found.iter().any(|x| x.message == "A JavaScript action isn't allowed" && x.object == Some(11)));
        // Written into the catalog's open action, or into a link off the page.
        let mut f = Fixture::new(level);
        f.catalog = "/OpenAction << /S /JavaScript /JS (1) >>".into();
        only(&f, "pdfx.javascript", "A {} action isn't allowed");
        let mut f = Fixture::new(level);
        f.page = "/Annots [11 0 R]".into();
        f.extra = vec![b"<< /Type /Annot /Subtype /Link /Rect [700 700 720 720] /A << /S /JavaScript /JS (1) >> >>".to_vec()];
        assert_eq!(only(&f, "pdfx.javascript", "A {} action isn't allowed").page, Some(0));
    }
}

#[test]
fn nothing_runs_by_itself() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.catalog = "/AA << /WP 11 0 R >>".into();
        f.extra = vec![b"<< /Type /Action /S /GoTo /D [3 0 R /Fit] >>".to_vec()];
        only(&f, "pdfx.actions", "The document has additional actions (/AA)");
        let mut f = Fixture::new(level);
        f.page = "/AA << /O << /S /GoTo /D [3 0 R /Fit] >> >>".into();
        assert_eq!(only(&f, "pdfx.actions", "Page {} has additional actions").message, "Page 1 has additional actions");
        let mut f = Fixture::new(level);
        f.page = "/Annots [11 0 R]".into();
        f.extra =
            vec![b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [0 0 0.9 0.9] /AA << /K << /S /GoTo /D [3 0 R /Fit] >> >> >>".to_vec()];
        only(&f, "pdfx.actions", "A {} annotation has additional actions");
        let mut f = Fixture::new(level);
        f.extra = vec![b"<< /FT /Tx /T (name) /Kids [] /AA << /C << /S /GoTo /D [3 0 R /Fit] >> >> >>".to_vec()];
        only(&f, "pdfx.actions", "A form field has additional actions");
        // A plain link action, off the page, is fine.
        let mut f = Fixture::new(level);
        f.page = "/Annots [11 0 R]".into();
        f.extra = vec![b"<< /Type /Annot /Subtype /Link /Rect [700 700 720 720] /A << /S /URI /URI (https://example.org) >> >>".to_vec()];
        clean(&f);
    }
}

#[test]
fn transparency_only_in_pdfx4() {
    let with = |level: Level, resources: &str, extra: Vec<Vec<u8>>| {
        let mut f = Fixture::new(level);
        f.resources = resources.into();
        f.extra = extra;
        f
    };
    let soft = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\x80");
    let masked = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /SMask 11 0 R", b"\0\0\0\xff");
    let cases: [(&str, Vec<Vec<u8>>, &str); 6] = [
        ("/ExtGState << /GS0 << /ca 0.5 >> >>", vec![], "A graphics state sets an opacity below 1"),
        ("/ExtGState << /GS0 << /CA 0 >> >>", vec![], "A graphics state sets an opacity below 1"),
        ("/ExtGState << /GS0 << /BM /Multiply >> >>", vec![], "A graphics state uses the {} blend mode"),
        ("/ExtGState << /GS0 << /BM [/Compatible /Screen] >> >>", vec![], "A graphics state uses the {} blend mode"),
        (
            "/ExtGState << /GS0 11 0 R >>",
            vec![b"<< /SMask << /S /Luminosity /G 12 0 R >> >>".to_vec(), stream("/Subtype /Form /BBox [0 0 1 1]", b"")],
            "A graphics state uses a soft mask",
        ),
        ("/XObject << /Im0 12 0 R >>", vec![soft, masked], "An image has a soft mask"),
    ];
    for (resources, extra, pattern) in cases {
        for level in Level::ALL {
            let f = with(level, resources, extra.clone());
            if level == Level::X4 {
                clean(&f);
            } else {
                only(&f, "pdfx.transparency", pattern);
            }
        }
    }
    // Entries held by reference are read through it.
    let indirect = |state: &str, values: &[&str]| {
        with(
            Level::X3_2003,
            "/ExtGState << /GS0 11 0 R >>",
            std::iter::once(state.as_bytes().to_vec()).chain(values.iter().map(|v| v.as_bytes().to_vec())).collect(),
        )
    };
    clean(&indirect("<< /SMask 12 0 R /ca 13 0 R /BM 14 0 R >>", &["/None", "1", "/Normal"]));
    only(&indirect("<< /ca 12 0 R >>", &["0.5"]), "pdfx.transparency", "A graphics state sets an opacity below 1");
    only(&indirect("<< /BM 12 0 R >>", &["[13 0 R]", "/Multiply"]), "pdfx.transparency", "A graphics state uses the {} blend mode");
    // Opaque, normal blending and no soft mask is not transparency.
    clean(&with(Level::X1a2003, "/ExtGState << /GS0 << /ca 1 /CA 1.0 /BM /Normal /SMask /None >> /GS1 << /BM [/Compatible] >> >>", vec![]));
}

#[test]
fn pdfx1a_is_cmyk_gray_and_spot_only() {
    let tint = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.5 1 0] /N 1 >>";
    let rgb_tint = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0.5 0] /N 1 >>";
    let image =
        |space: &str| stream(&format!("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace {space} /BitsPerComponent 8"), b"\0\0\0");
    for level in [Level::X1a2001, Level::X1a2003] {
        let with = |resources: String, content: &str, extra: Vec<Vec<u8>>| {
            let mut f = Fixture::new(level);
            f.resources = resources;
            f.content = content.into();
            f.extra = extra;
            f
        };
        let not_allowed = "The {} colour space isn't allowed: PDF/X-1a allows only CMYK, gray and spot colour";
        // An image's own space, with the object it is in.
        let found = only(&with("/XObject << /Im0 11 0 R >>".into(), "/Im0 Do", vec![image("/DeviceRGB")]), "pdfx.colour", not_allowed);
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(11)));
        // A space a resource dictionary lists, on the page that lists it.
        for (space, family) in [
            ("[/ICCBased 10 0 R]", "ICCBased"),
            ("[/Lab << /WhitePoint [0.9505 1 1.089] >>]", "Lab"),
            ("[/CalRGB << /WhitePoint [0.9505 1 1.089] >>]", "CalRGB"),
        ] {
            let found = only(&with(format!("/ColorSpace << /CS0 {space} >>"), "/CS0 cs 1 0 0 sc 0 0 1 1 re f", vec![]), "pdfx.colour", not_allowed);
            assert_eq!((found.value.as_deref(), found.page, found.object), (Some(family), Some(0), Some(3)));
        }
        // A spot colour drawn in RGB where its ink is missing, or an indexed image over RGB.
        let spot = format!("/ColorSpace << /CS0 [/Separation /Orange /DeviceRGB {rgb_tint}] >>");
        assert_eq!(only(&with(spot, "/CS0 cs 1 scn 0 0 1 1 re f", vec![]), "pdfx.colour", not_allowed).value.as_deref(), Some("DeviceRGB"));
        only(&with("/XObject << /Im0 11 0 R >>".into(), "/Im0 Do", vec![image("[/Indexed /DeviceRGB 0 <FF8000>]")]), "pdfx.colour", not_allowed);
        // RGB set by content operators.
        only(
            &with(String::new(), "1 0 0 rg 0 0 10 10 re f", vec![]),
            "pdfx.colour",
            "Content uses DeviceRGB colour: PDF/X-1a allows only CMYK, gray and spot colour",
        );
        // CMYK, gray and spot colour over CMYK are fine.
        clean(&with(
            format!("/ColorSpace << /CS0 [/Separation /Orange /DeviceCMYK {tint}] /CS1 [/DeviceN [/Orange /Black] /DeviceCMYK {tint}] >>"),
            "0.5 g /CS0 cs 1 scn 0 0 1 1 re f",
            vec![],
        ));
        clean(&with("/XObject << /Im0 11 0 R >>".into(), "/Im0 Do", vec![image("/DeviceGray")]));
        // A chain deeper than the walk follows (here a spot colour whose alternate is itself) is
        // reported rather than passed: what it draws in isn't known.
        let found = only(
            &with(
                "/ColorSpace << /CS0 11 0 R >>".into(),
                "/CS0 cs 1 scn 0 0 1 1 re f",
                vec![format!("[/Separation /Orange 11 0 R {tint}]").into_bytes()],
            ),
            "pdfx.colour",
            "A colour space is nested too deeply for the spaces under it to be checked",
        );
        assert_eq!((found.page, found.object), (Some(0), Some(3)));
    }
}

#[test]
fn pdfx3_and_4_device_colour_matches_the_output_intent() {
    for level in [Level::X3_2002, Level::X3_2003, Level::X4] {
        let with = |resources: &str, content: &str, extra: Vec<Vec<u8>>| {
            let mut f = Fixture::new(level);
            f.resources = resources.into();
            f.content = content.into();
            f.extra = extra;
            f
        };
        // Under a CMYK output intent: RGB set by content, or an RGB image.
        let found = only(
            &with("", "1 0 0 rg 0 0 10 10 re f", vec![]),
            "pdfx.colour",
            "Content uses {} colour, which doesn't match the output intent's colour space",
        );
        assert_eq!(found.value.as_deref(), Some("DeviceRGB"));
        let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", b"\0\0\0");
        let found = only(
            &with("/XObject << /Im0 11 0 R >>", "/Im0 Do", vec![image]),
            "pdfx.colour",
            "{} colour doesn't match the output intent's colour space",
        );
        assert_eq!(found.object, Some(11));
        // DefaultRGB maps DeviceRGB into a device-independent space, which the profile renders.
        clean(&with(
            "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] >>",
            "1 0 0 rg 0 0 10 10 re f",
            vec![stream("/N 3", &icc(b"mntr", b"RGB ", &[b"A2B0"]))],
        ));
        // Device-independent colour, gray and spot colour are fine.
        clean(&with("/ColorSpace << /CS0 [/Lab << /WhitePoint [0.9505 1 1.089] >>] >>", "0.5 g /CS0 cs 50 0 0 sc 0 0 1 1 re f", vec![]));
        // Under an RGB output intent, CMYK and gray are what don't match.
        let mut f = with("", "0 0 0 1 k 0.5 g 0 0 10 10 re f", vec![]);
        f.profile_dict = "/N 3".into();
        f.profile = icc(b"prtr", b"RGB ", &[b"A2B1"]);
        let found = findings(&f.doc(), level);
        let values: Vec<_> = found.iter().map(|x| (x.rule, x.value.as_deref())).collect();
        assert_eq!(values, [("pdfx.colour", Some("DeviceGray")), ("pdfx.colour", Some("DeviceCMYK"))], "{found:#?}");
    }
}

/// What a document declares: a blank entry in the document information leaves the metadata's
/// version to be read; a conformance level that isn't one of PDF/X-1:2001's names nothing; and the
/// metadata's version is found by its namespace, whatever prefix the packet gives it.
#[test]
fn the_declared_version_is_read_whole() {
    // A blank GTS_PDFXVersion, with PDF/X-4 in the metadata.
    let mut f = Fixture::new(Level::X4);
    f.info = "/Title (Proof) /GTS_PDFXVersion ( ) /Trapped /False".into();
    assert_eq!(declared(&f.doc()), Some(Level::X4));
    assert_eq!(declared_version(&f.doc()).as_deref(), Some("PDF/X-4"));
    // PDF/X-1:2001 with another version where its conformance level goes.
    let mut f = Fixture::new(Level::X1a2001);
    f.info = "/Title (Proof) /GTS_PDFXVersion (PDF/X-1:2001) /GTS_PDFXConformance (PDF/X-3:2003) /Trapped /False".into();
    assert_eq!(declared(&f.doc()), None);
    assert_eq!(declared_version(&f.doc()).as_deref(), Some("PDF/X-1:2001"));
    // The full PDF/X-1 conformance level is declared but not one checked here.
    f.info = "/Title (Proof) /GTS_PDFXVersion (PDF/X-1:2001) /GTS_PDFXConformance (PDF/X-1:2001) /Trapped /False".into();
    assert_eq!(declared(&f.doc()), None);
    // The identification namespace bound to another prefix.
    let mut f = Fixture::new(Level::X4);
    f.info = "/Title (Proof) /Trapped /False".into();
    f.xmp = f.xmp.replace("xmlns:pdfxid=", "xmlns:px=").replace("pdfxid:GTS_PDFXVersion", "px:GTS_PDFXVersion");
    assert_eq!(declared(&f.doc()), Some(Level::X4));
    clean(&f);
}

/// An output profile's transform is data the profile holds, not only an entry naming it.
#[test]
fn the_output_profile_holds_its_transform() {
    let whole = icc(b"prtr", b"CMYK", &[b"A2B1"]);
    let data = 132 + 12;
    let held = (whole.len() - data) as u32;
    // Besides the whole table: no data, data outside the profile, a header without its tables, a
    // table one entry short, and data of another type.
    let cases = [(0, held, b"mft2"), (0, 0, b"mft2"), (4000, 16, b"mft2"), (0, 52, b"mft2"), (0, held - 2, b"mft2"), (0, held, b"desc")];
    for (case, (offset, len, kind)) in cases.into_iter().enumerate() {
        let mut profile = whole.clone();
        profile[136..140].copy_from_slice(&(if offset == 0 { data as u32 } else { offset }).to_be_bytes());
        profile[140..144].copy_from_slice(&len.to_be_bytes());
        profile[data..data + 4].copy_from_slice(kind);
        let mut f = Fixture::new(Level::X4);
        f.profile = profile;
        if case == 0 {
            clean(&f);
        } else {
            only(&f, "pdfx.output-profile", "The output intent's profile has no device-to-PCS transform (AToB1 or grayTRC)");
        }
    }
}

/// An empty OutputConditionIdentifier names no printing condition.
#[test]
fn an_empty_output_condition_identifier_is_none() {
    for level in Level::ALL {
        let mut f = Fixture::new(level);
        f.intent = f.intent.replace("(FOGRA39)", "()");
        only(&f, "pdfx.output-intent", "The PDF/X output intent has no OutputConditionIdentifier");
    }
    // Nor does it when the intent names a registry characterization instead of a profile.
    let mut f = Fixture::new(Level::X1a2003);
    f.intent = "<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier ( ) /RegistryName (http://www.color.org) >>".into();
    only(&f, "pdfx.output-intent", "The PDF/X output intent has no OutputConditionIdentifier");
}

/// A page box with an entry that isn't a number is malformed, not a shorter rectangle.
#[test]
fn a_page_box_with_a_non_number_is_malformed() {
    let mut f = Fixture::new(Level::X4);
    f.boxes = "/MediaBox [0 0 620 820] /BleedBox [1 1 619 819] /TrimBox [10 10 /Bad 610 810]".into();
    only(&f, "pdfx.page-boxes", "The page has neither a TrimBox nor an ArtBox");
    // An optional box that is malformed is said to be, not taken for one the page leaves out.
    for name in ["CropBox", "BleedBox", "ArtBox"] {
        let mut f = Fixture::new(Level::X4);
        f.boxes = format!("/MediaBox [0 0 620 820] /TrimBox [10 10 610 810] /{name} [0 0 /Bad 620 820]");
        let found = only(&f, "pdfx.page-boxes", "The page's {} isn't a valid rectangle");
        assert_eq!((found.value.as_deref(), found.page), (Some(name), Some(0)));
    }
    let mut f = Fixture::new(Level::X4);
    f.boxes = "/MediaBox [0 0 620 820 5] /BleedBox [1 1 619 819] /TrimBox [10 10 610 810]".into();
    only(&f, "pdfx.page-boxes", "The page has no valid MediaBox");
}

#[test]
fn only_fonts_something_draws_with_are_checked() {
    let helvetica = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec();
    // A font only the interactive form's default resources list, or that nothing lists, isn't drawn.
    let mut f = Fixture::new(Level::X4);
    f.catalog = "/AcroForm << /Fields [] /DR 11 0 R >>".into();
    f.extra = vec![b"<< /Font << /Helv 12 0 R >> >>".to_vec(), helvetica.clone(), helvetica.clone()];
    clean(&f);
    // One a page draws with is, though the default resources list it too.
    f.resources = "/Font << /F1 5 0 R /F2 12 0 R >>".into();
    f.extra = vec![b"<< /Font << /Helv 12 0 R >> >>".to_vec(), helvetica.clone()];
    let found = only(&f, "pdfx.fonts", "The font {} isn't embedded");
    assert_eq!((found.value.as_deref(), found.object), (Some("Helvetica"), Some(12)));
    // So is one only a graphics state selects.
    f.resources = "/ExtGState << /GS << /Font [12 0 R 12] >> >>".into();
    let found = only(&f, "pdfx.fonts", "The font {} isn't embedded");
    assert_eq!(found.object, Some(12));
    // So is one a field's appearance draws with (the field on the slug, outside the bleed).
    f.resources = String::new();
    f.page = "/Annots [13 0 R]".into();
    f.extra = vec![
        b"<< /Font << /Helv 12 0 R >> >>".to_vec(),
        helvetica,
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /Rect [0 0 0.5 0.5] /F 4 /AP << /N 14 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 20 10] /Resources << /Font << /Helv 12 0 R >> >>", b"BT /Helv 9 Tf (A) Tj ET"),
    ];
    let found = only(&f, "pdfx.fonts", "The font {} isn't embedded");
    assert_eq!(found.object, Some(12));
    // And one of the default resources themselves, where an appearance names them as its own.
    let names_them = stream("/Type /XObject /Subtype /Form /BBox [0 0 20 10] /Resources 11 0 R", b"BT /Helv 9 Tf (A) Tj ET");
    f.extra[3] = names_them.clone();
    let found = only(&f, "pdfx.fonts", "The font {} isn't embedded");
    assert_eq!(found.object, Some(12));
    // A form nothing draws doesn't make them more than a palette.
    f.page = String::new();
    f.extra = vec![b"<< /Font << /Helv 12 0 R >> >>".to_vec(), f.extra[1].clone(), names_them];
    clean(&f);
}

/// Resources that lead back to themselves, through a reference to the dictionary, to one of its
/// lists or to a soft mask, are followed once.
#[test]
fn resources_that_name_themselves_are_verified() {
    for (resources, other) in [
        ("<< /ExtGState << /GS << /Resources 12 0 R >> >> >>", "null"),
        ("<< /Font << /T3 << /Type /Font /Subtype /Type3 /Resources 12 0 R >> >> >>", "null"),
        ("<< /Font 13 0 R >>", "<< /T3 << /Type /Font /Subtype /Type3 /Resources << /Font 13 0 R >> >> >>"),
        ("<< /ExtGState << /GS << /SMask 13 0 R >> >> >>", "<< /G << /Resources << /ExtGState << /GS << /SMask 13 0 R >> >> >> >> >>"),
    ] {
        let mut f = Fixture::new(Level::X4);
        f.resources = "/XObject << /Fm0 11 0 R >>".into();
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 12 0 R", b"1 0 0 rg 0 0 1 1 re f");
        f.extra = vec![form, resources.into(), other.into()];
        let found = findings(&f.doc(), Level::X4);
        assert!(found.iter().any(|f| f.rule == "pdfx.colour" && f.object == Some(11)), "{resources}: {found:#?}");
    }
}

/// A font file entry embeds a font only when it is a stream.
#[test]
fn a_font_file_entry_must_be_a_stream() {
    let mut f = Fixture::new(Level::X4);
    f.font = "<< /Type /Font /Subtype /TrueType /BaseFont /Sans /FirstChar 32 /LastChar 126 /FontDescriptor 11 0 R >>".into();
    f.extra = vec![
        b"<< /Type /FontDescriptor /FontName /Sans /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 \
          /CapHeight 700 /StemV 80 /FontFile2 42 >>"
            .to_vec(),
    ];
    assert_eq!(only(&f, "pdfx.fonts", "The font {} isn't embedded").value.as_deref(), Some("Sans"));
}

/// Any opacity below 1 is transparency, however close to 1.
#[test]
fn an_opacity_just_below_one_is_transparency() {
    for (ca, transparent) in [("0.9999995", true), ("1", false), ("1.0", false)] {
        let mut f = Fixture::new(Level::X3_2003);
        f.resources = "/ExtGState << /G0 11 0 R >>".into();
        f.extra = vec![format!("<< /Type /ExtGState /ca {ca} >>").into_bytes()];
        if transparent {
            only(&f, "pdfx.transparency", "A graphics state sets an opacity below 1");
        } else {
            clean(&f);
        }
    }
}

/// Content that can't be read can't be cleared of colour the level forbids.
#[test]
fn content_that_cannot_be_read_is_reported() {
    for level in Level::ALL {
        let mut doc = Fixture::new(level).doc();
        let mut dict = Dict::new();
        // Damaged data decodes leniently; a filter there is no decoder for can't be read at all.
        dict.set(b"Filter".to_vec(), Object::name("NoSuchDecode"));
        doc.set(ObjRef::new(4, 0), Object::Stream(pdfcraft_cos::Stream::from_raw(dict, b"0 0 0 1 k".to_vec())));
        let found = findings(&doc, level);
        assert!(found.iter().any(|f| f.pattern == "Some content could not be read for device colour"), "{}: {found:#?}", level.label());
    }
}

/// A `Default` space maps device colour only where it is defined: one page's DefaultRGB doesn't
/// clear RGB drawn in a form with resources of its own.
#[test]
fn a_default_space_maps_colour_only_in_its_own_resources() {
    let rgb_profile = || stream("/N 3", &icc(b"mntr", b"RGB ", &[b"A2B0"]));
    let image = || stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", b"\0\0\0");
    let form_with_default = || {
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /ColorSpace << /DefaultRGB [/ICCBased 11 0 R] >> /XObject << /Im0 12 0 R >> >>",
            b"/Im0 Do 1 0 0 rg 0 0 1 1 re f",
        )
    };
    for level in [Level::X3_2003, Level::X4] {
        // The page's DefaultRGB covers the RGB the page lists and draws, and its only scope.
        let mut f = Fixture::new(level);
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] /CS0 /DeviceRGB >> /XObject << /Im0 12 0 R >>".into();
        f.content = "1 0 0 rg 0 0 10 10 re f /Im0 Do".into();
        f.extra = vec![rgb_profile(), image()];
        clean(&f);
        // A form with resources of its own and no DefaultRGB is a scope the page's doesn't reach:
        // an RGB image drawn there is checked against the output intent,
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << /Im0 12 0 R >> >>", b"/Im0 Do");
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] >> /XObject << /Fm0 13 0 R >>".into();
        f.content = "/Fm0 Do".into();
        f.extra = vec![rgb_profile(), image(), form];
        let found = only(&f, "pdfx.colour", "{} colour doesn't match the output intent's colour space");
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(12)));
        // and so is RGB set by that form's content, though the page's own RGB content is covered.
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << >>", b"1 0 0 rg 0 0 1 1 re f");
        f.content = "1 0 0 rg 0 0 1 1 re f /Fm0 Do".into();
        f.extra = vec![rgb_profile(), stream("", b""), form];
        let found = only(&f, "pdfx.colour", "Content uses {} colour, which doesn't match the output intent's colour space");
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(13)));
        f.extra = vec![rgb_profile(), image(), form_with_default()];
        f.content = "/Fm0 Do".into();
        // The form's own DefaultRGB covers what it draws.
        clean(&f);
    }
}

/// A blank `GTS_PDFXVersion` in the document information declares nothing, so PDF/X-4 declared
/// in the metadata alone doesn't disagree with it.
#[test]
fn a_blank_info_version_does_not_conflict_with_the_metadata() {
    let mut f = Fixture::new(Level::X4);
    f.info = f.info.replace("/GTS_PDFXVersion (PDF/X-4)", "/GTS_PDFXVersion ( )");
    assert_eq!(declared(&f.doc()), Some(Level::X4));
    clean(&f);
}

/// A `Default` space maps device colour only when it is a colour space, and a CIE-based one.
#[test]
fn a_default_space_that_is_not_a_cie_space_maps_nothing() {
    for (default, extra) in [("42", None), ("/DeviceRGB", None), ("11 0 R", Some(b"(not a space)".to_vec())), ("[/Pattern]", None)] {
        let mut f = Fixture::new(Level::X4);
        f.resources = format!("/ColorSpace << /DefaultRGB {default} >>");
        f.content = "1 0 0 rg 0 0 10 10 re f".into();
        f.extra = extra.into_iter().collect();
        let found = only(&f, "pdfx.colour", "Content uses {} colour, which doesn't match the output intent's colour space");
        assert_eq!(found.value.as_deref(), Some("DeviceRGB"), "{default}");
    }
}

/// Device colour is checked where it is drawn: other scopes of the file, drawn or not, neither
/// hide it nor make it fail.
#[test]
fn device_colour_is_checked_where_it_is_drawn() {
    let rgb_profile = || stream("/N 3", &icc(b"mntr", b"RGB ", &[b"A2B0"]));
    let image = || stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", b"\0\0\0");
    for level in [Level::X3_2003, Level::X4] {
        // An RGB image drawn only on a page whose DefaultRGB maps it conforms, though a form the
        // page never draws has no DefaultRGB.
        let mut f = Fixture::new(level);
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] >> /XObject << /Im0 12 0 R >>".into();
        f.content = "/Im0 Do".into();
        let unused = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << >>", b"1 0 0 rg 0 0 1 1 re f");
        f.extra = vec![rgb_profile(), image(), unused.clone()];
        clean(&f);
        // Drawn from a form the page draws, it is reported.
        let outer = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << /Fm1 13 0 R >> >>", b"/Fm1 Do");
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] >> /XObject << /Im0 12 0 R /Fm0 14 0 R >>".into();
        f.content = "/Im0 Do /Fm0 Do".into();
        f.extra = vec![rgb_profile(), image(), unused, outer];
        let found = only(&f, "pdfx.colour", "Content uses {} colour, which doesn't match the output intent's colour space");
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(13)));
        // RGB a form without DefaultRGB sets is reported, though the page that draws it lists a
        // DeviceRGB space its own DefaultRGB covers.
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << >>", b"1 0 0 rg 0 0 1 1 re f");
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] /CS0 /DeviceRGB >> /XObject << /Fm0 13 0 R >>".into();
        f.content = "/CS0 cs 1 0 0 sc 0 0 1 1 re f /Fm0 Do".into();
        f.extra = vec![rgb_profile(), stream("", b""), form];
        let found = only(&f, "pdfx.colour", "Content uses {} colour, which doesn't match the output intent's colour space");
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(13)));
        // So is the RGB of a Type3 font only a graphics state selects.
        f.resources = "/ExtGState << /GS << /Font [11 0 R 12] >> >>".into();
        f.content = "BT /GS gs (A) Tj ET".into();
        let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 \
                    /Widths [1000] /Encoding << /Differences [65 /a] >> /CharProcs << /a 12 0 R >> /Resources << >> >>";
        f.extra = vec![font.into(), stream("", b"1000 0 d0 1 0 0 rg 0 0 500 500 re f")];
        let found = only(&f, "pdfx.colour", "Content uses {} colour, which doesn't match the output intent's colour space");
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(11)));
        // One without resources of its own draws with those of the page that selects it, so the
        // page's DefaultRGB covers its colour.
        let bare = font.replace(" /Resources << >>", "");
        let glyph = || stream("", b"1000 0 d0 1 0 0 rg 0 0 500 500 re f");
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 13 0 R] >> /ExtGState << /GS << /Font [11 0 R 12] >> >>".into();
        f.extra = vec![bare.clone().into(), glyph(), rgb_profile()];
        clean(&f);
        // A Type3 font written into a form's resources is read too, under the form's own DefaultRGB.
        f.resources = "/XObject << /Fm0 11 0 R >>".into();
        f.content = "/Fm0 Do".into();
        for (default, covered) in [("", false), ("/ColorSpace << /DefaultRGB [/ICCBased 13 0 R] >>", true)] {
            let dict = format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << {default} /Font << /T3 {bare} >> >>");
            f.extra = vec![stream(&dict, b"BT /T3 9 Tf (A) Tj ET"), glyph(), rgb_profile()];
            if covered {
                clean(&f);
            } else {
                let found = only(&f, "pdfx.colour", "Content uses {} colour, which doesn't match the output intent's colour space");
                assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(11)));
            }
        }
        // An image's or a shading's own space counts where the pages can draw it, and only there.
        let shading = || b"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 1 0] /Function 9 0 R >>".to_vec();
        f.extra = vec![image(), shading(), b"<< /PatternType 2 /Shading 12 0 R >>".to_vec()];
        f.content = "0 g".into();
        for (resources, at) in
            [("", None), ("/XObject << /Im0 11 0 R >>", Some(11)), ("/Shading << /Sh0 12 0 R >>", Some(12)), ("/Pattern << /P0 13 0 R >>", Some(12))]
        {
            f.resources = resources.into();
            match at {
                None => clean(&f),
                Some(_) => assert_eq!(only(&f, "pdfx.colour", "{} colour doesn't match the output intent's colour space").object, at),
            }
        }
        // A form nothing draws doesn't take the page's DefaultRGB away from an image both name.
        f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 12 0 R] >> /XObject << /Im0 11 0 R >>".into();
        let unused = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << /Im0 11 0 R >> >>", b"/Im0 Do");
        f.extra = vec![image(), rgb_profile(), unused];
        clean(&f);
        // The spaces a resource dictionary lists count where the pages can draw with it, and only there.
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 11 0 R", b"0 0 1 1 re f");
        f.resources = String::new();
        f.content = "0 g".into();
        f.extra = vec![b"<< /ColorSpace << /CS0 /DeviceRGB >> >>".to_vec(), form];
        clean(&f);
        f.resources = "/XObject << /Fm0 12 0 R >>".into();
        let found = only(&f, "pdfx.colour", "{} colour doesn't match the output intent's colour space");
        assert_eq!((found.value.as_deref(), found.object), (Some("DeviceRGB"), Some(11)));
    }
}

/// Every problem the rules can report is listed in `WORDINGS`, so an interface showing them in
/// another language has something to translate.
#[test]
fn wordings_are_complete() {
    let source = include_str!("../pdfx.rs");
    let source = source.split("#[cfg(test)]").next().unwrap_or_default();
    let mut said = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find(".add(") {
        // Step over the rule, then take the wording if it is written here.
        let after = rest[at + 5..].trim_start();
        let rule = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
        let (rule, after) = after.split_at(rule);
        let after = after.trim_start().strip_prefix(',').unwrap_or(after).trim_start();
        rest = after;
        // A wording held in a variable can't be read here, so it must not be skipped quietly: only
        // the font check's, which reports PDF/A's font wordings (allowed for below), is.
        let Some(text) = after.strip_prefix('"') else {
            assert!(
                rule == "FONTS" && after.starts_with("pattern,"),
                "an f.add whose wording isn't written in the call: {}",
                after.chars().take(80).collect::<String>()
            );
            continue;
        };
        let Some(end) = text.find('"') else { break };
        said.push(&text[..end]);
        rest = &text[end..];
    }
    assert!(said.len() >= 45, "the wordings are not being read off the file: {said:#?}");
    let missing: Vec<&&str> = said.iter().filter(|w| !WORDINGS.contains(w)).collect();
    assert!(missing.is_empty(), "add these to WORDINGS: {missing:#?}");
    // The two font wordings come from PDF/A's font check.
    let unsaid: Vec<&&str> = WORDINGS.iter().filter(|w| !said.contains(w) && !w.starts_with("The font") && !w.starts_with("A font")).collect();
    assert!(unsaid.is_empty(), "WORDINGS lists problems the rules no longer report: {unsaid:#?}");
}

/// Damaged files are verified, not a reason to stop: nothing here may panic.
#[test]
fn damaged_documents_are_verified() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OutputIntents 5 0 R /Metadata 7 0 R /Names << /JavaScript 3 >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 3 0 R 4 0 R] /Count 3 /MediaBox [0 0 1e308 -1e308] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /TrimBox [0 0 (a) 1] /BleedBox 9 0 R /Annots [null 3 0 R << /Subtype /Text /Rect [1 1] >>] \
          /Resources << /ColorSpace << /A [/Indexed [/Indexed [/Indexed [/Indexed [/Indexed [/Indexed /DeviceRGB]]]]]] /B 6 0 R >> /ExtGState << /G 3 0 R >> >> >>"
            .to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /ArtBox [0 0 10 10] /TrimBox [0 0 10 10] >>".to_vec(),
        b"[<< /S /GTS_PDFX /DestOutputProfile 8 0 R >> << /S /GTS_PDFX /DestOutputProfile 3 >> 42]".to_vec(),
        b"[/Separation /S 6 0 R null]".to_vec(),
        b"<< /Length 5 >>\nstream\n<rdf:\nendstream".to_vec(),
        stream("/N 99", &icc(b"prtr", b"CMYK", &[])[..130]),
    ];
    let doc = pdf(&objs, "/Info << /Trapped 3 0 R >> /ID 4");
    for level in Level::ALL {
        let found = findings(&doc, level);
        assert!(!found.is_empty());
    }
}

#[test]
fn export_x4_upgrades_an_older_header_without_touching_the_artwork_or_source() {
    let mut f = Fixture::new(Level::X3_2002);
    f.catalog = "/Version /1.4".into();
    f.metadata.clear();
    f.id = "";
    f.intents = "[]".into();
    f.info.clear();
    f.boxes = "/MediaBox [0 0 620 820] /CropBox [20 20 600 800]".into();
    f.resources = "/ExtGState << /Half << /ca 0.5 >> >>".into();
    f.content = format!("/Half gs {}", f.content);
    let mut doc = f.doc();
    doc.set_version("1.4");
    let bytes = convert_x4(&doc, Some((&f.profile, "Press A")), "A & B <proof>", 1_700_000_000).unwrap();
    let copy = Document::open(bytes).unwrap();
    assert_eq!(copy.version(), "1.6");
    assert!(crate::catalog(&copy).get(b"Version").is_none());
    assert!(findings(&copy, Level::X4).is_empty());
    assert_eq!(crate::info(&copy, "Title").as_deref(), Some("A & B <proof>"));
    let page = &pdfcraft_model::pages(&copy)[0].dict;
    assert_eq!(rect(&copy, page.get(b"TrimBox")), Some([20., 20., 600., 800.]));
    assert!(page.get(b"BleedBox").is_none());
    assert!(crate::page_uses_transparency(&copy, page));
    let contents = copy.resolve(page.get(b"Contents").unwrap());
    let Object::Stream(stream) = &*contents else { panic!("no page stream") };
    assert_eq!(stream.decoded().unwrap(), f.content.as_bytes());
    // The embedded font program is the source's, byte for byte.
    let font_program = |d: &Document| {
        let font = d.resolve(pdfcraft_model::pages(d)[0].dict.get(b"Resources")?.as_dict()?.get(b"Font")?.as_dict()?.get(b"F1")?);
        let descriptor = d.resolve(font.as_dict()?.get(b"FontDescriptor")?);
        match &*d.resolve(descriptor.as_dict()?.get(b"FontFile2")?) {
            Object::Stream(program) => program.decoded().ok(),
            _ => None,
        }
    };
    assert!(font_program(&copy).is_some_and(|program| Some(&program) == font_program(&doc).as_ref()));
    assert_eq!(doc.version(), "1.4");
    assert_eq!(declared(&doc), None);
    assert!(pdfcraft_model::pages(&doc)[0].dict.get(b"TrimBox").is_none());
    assert!(crate::metadata(&doc).is_none());
}

#[test]
fn export_x4_reuses_the_press_and_keeps_unrelated_metadata() {
    let mut f = Fixture::new(Level::X1a2001);
    f.xmp = f
        .xmp
        .replace("pdfxid:", "press:")
        .replace("xmlns:pdfxid", "xmlns:press")
        .replace("xmlns:dc=", "xmlns:legacy='http://ns.adobe.com/pdfx/1.3/' legacy:GTS_PDFXVersion='PDF/X-1a:2001' xmlns:dc=")
        .replace("xmlns:dc=", "xmlns:private='urn:press:job' private:ticket='A&amp;B' xmlns:dc=");
    let bytes = convert_x4(&f.doc(), None, "Unused", 1_700_000_000).unwrap();
    let copy = Document::open(bytes).unwrap();
    assert_eq!(declared(&copy), Some(Level::X4));
    assert_eq!(crate::declared(&copy).output_intents, ["FOGRA39"]);
    assert!(crate::info(&copy, "GTS_PDFXConformance").is_none());
    let packet = crate::metadata(&copy).unwrap();
    assert_eq!(xmp::property(&packet, "urn:press:job", "ticket", &[]).as_deref(), Some("A&B"));
    assert_eq!(xmp::property(&packet, xmp::DC, "title", &[]).as_deref(), Some("Proof"));
    assert_eq!(packet.matches("GTS_PDFXVersion").count(), 1);
    assert_eq!(packet.matches("xmp:ModifyDate").count(), 1);
    // A property the file leaves blank is written like a missing one, not kept before the new value.
    let mut blank = Fixture::new(Level::X4);
    blank.xmp =
        blank.xmp.replace("uuid:6f1d1c4e-0000-4000-8000-000000000001", " ").replace("2026-10-15T09:00:00Z</xmp:CreateDate>", "</xmp:CreateDate>");
    let copy = Document::open(convert_x4(&blank.doc(), None, "Unused", 1_700_000_000).unwrap()).unwrap();
    let packet = crate::metadata(&copy).unwrap();
    for (namespace, name) in [(xmp::XMP_MM, "DocumentID"), (xmp::XMP_BASIC, "CreateDate")] {
        assert!(xmp::property(&packet, namespace, name, &[]).is_some_and(|value| !value.trim().is_empty()), "{name}");
    }
}

#[test]
fn export_x4_refuses_an_unusable_profile_or_unresolved_print_problem() {
    let mut f = Fixture::new(Level::X4);
    f.intents = "[]".into();
    let doc = f.doc();
    let refuse = |bytes: &[u8]| convert_x4(&doc, Some((bytes, "Chosen")), "Doc", 0).unwrap_err();
    assert!(refuse(&f.profile[..90]).contains("ICC"));
    assert!(refuse(&icc(b"mntr", b"RGB ", &[b"A2B1"])).contains("ICC"));
    assert!(refuse(&icc(b"prtr", b"CMYK", &[b"desc"])).contains("ICC"));
    assert!(convert_x4(&doc, None, "Doc", 0).unwrap_err().contains("output-intent"));
    f.content = "1 0 0 rg 10 10 10 10 re f".into();
    assert!(convert_x4(&f.doc(), Some((&f.profile, "Press")), "Doc", 0).unwrap_err().contains("pdfx.colour"));
    f.boxes = "/MediaBox [0 0 50 50] /TrimBox [5 5 5 20]".into();
    assert!(convert_x4(&f.doc(), Some((&f.profile, "Press")), "Doc", 0).unwrap_err().contains("TrimBox"));
    f.boxes = "/MediaBox [0 0 50 50]".into();
    f.xmp = "not XML".into();
    assert!(convert_x4(&f.doc(), Some((&f.profile, "Press")), "Doc", 0).unwrap_err().contains("XMP"));
}

#[test]
fn export_x4_does_not_silently_discard_unsupported_features() {
    let mut f = Fixture::new(Level::X4);
    let mut doc = f.doc();
    doc.set_version("2.0");
    assert!(convert_x4(&doc, None, "Doc", 0).unwrap_err().contains("downgrade"));
    for (entry, why) in [
        ("/Version /2.0", "downgrade"),
        ("/Extensions << >>", "downgrade"),
        ("/Perms << >>", "unprotected"),
        ("/AcroForm << /Fields [] >>", "AcroForm"),
        ("/Names << /EmbeddedFiles << /Names [] >> >>", "embedded files"),
        ("/OCProperties << >>", "OCProperties"),
    ] {
        f.catalog = entry.into();
        let err = convert_x4(&f.doc(), None, "Doc", 0).unwrap_err();
        assert!(err.contains(why), "{entry}: {err}");
    }
    f.catalog.clear();
    // A file attached through an annotation outside the bleed, which the checks let through.
    let mut attached = f.clone();
    attached.page = "/Annots [<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 0.5 0.5] /F 4 \
                     /FS << /Type /Filespec /F (a.txt) /EF << /F 11 0 R >> >> >>]"
        .into();
    attached.extra = vec![stream("", b"hi")];
    assert!(convert_x4(&attached.doc(), None, "Doc", 0).unwrap_err().contains("embedded files"));
    f.font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into();
    assert!(convert_x4(&f.doc(), None, "Doc", 0).unwrap_err().contains("font"));
}

/// A null value is no entry (ISO 32000-1, 7.3.9): it neither stops the export nor stands for a box.
#[test]
fn export_x4_takes_a_null_entry_for_a_missing_one() {
    let mut f = Fixture::new(Level::X4);
    f.catalog = "/AcroForm null /Names << /EmbeddedFiles null >>".into();
    f.boxes = "/MediaBox [0 0 620 820] /CropBox null /TrimBox null /ArtBox null".into();
    let copy = Document::open(convert_x4(&f.doc(), None, "Doc", 0).unwrap()).unwrap();
    let page = &pdfcraft_model::pages(&copy)[0];
    assert_eq!(rect(&copy, page.dict.get(b"TrimBox")), Some([0.0, 0.0, 620.0, 820.0]));
}

#[test]
fn export_x4_checks_the_embedded_profile_and_can_replace_it() {
    let mut f = Fixture::new(Level::X4);
    let valid = f.profile.clone();
    f.profile[8] = 0;
    assert!(convert_x4(&f.doc(), None, "Doc", 0).unwrap_err().contains("ICC"));
    f.profile[8] = 4;
    f.profile[20..24].copy_from_slice(b"XXXX");
    let doc = f.doc();
    assert!(convert_x4(&doc, None, "Doc", 0).unwrap_err().contains("ICC"));
    let bytes = convert_x4(&doc, Some((&valid, "New press")), "Doc", 0).unwrap();
    let copy = Document::open(bytes).unwrap();
    assert_eq!(crate::declared(&copy).output_intents, ["Custom"]);
    // The one output intent holds the chosen profile, byte for byte.
    let intents = copy.resolve(crate::catalog(&copy).get(b"OutputIntents").unwrap());
    let intent = copy.resolve(&intents.as_array().unwrap()[0]);
    let embedded = copy.resolve(intent.as_dict().unwrap().get(b"DestOutputProfile").unwrap());
    let Object::Stream(embedded) = &*embedded else { panic!("the profile is not a stream") };
    assert_eq!(embedded.decoded_within(MAX_PROFILE_BYTES).unwrap(), valid);
    assert_eq!(crate::declared(&doc).output_intents, ["FOGRA39"]);
    assert_ne!(copy.trailer().get(b"ID"), doc.trailer().get(b"ID"));
    // A copy exports again, and what an export replaces in the metadata does not pile up.
    let again = Document::open(convert_x4(&copy, None, "Doc", 1).unwrap()).unwrap();
    let third = Document::open(convert_x4(&again, None, "Doc", 2).unwrap()).unwrap();
    let descriptions = |d: &Document| crate::metadata(d).unwrap().matches("<rdf:Description").count();
    assert!(descriptions(&third) <= descriptions(&again));
    assert!(findings(&third, Level::X4).is_empty());
}

#[test]
fn review_javascript_in_next_is_checked_even_in_arrays_and_cycles() {
    let mut f = Fixture::new(Level::X4);
    f.catalog = "/OpenAction << /S /GoTo /D [3 0 R /Fit] /Next << /S /JavaScript /JS (1) >> >>".into();
    assert!(!only_rule(&f, "pdfx.javascript").is_empty());
    assert!(convert_x4(&f.doc(), None, "Doc", 0).is_err());
    f.catalog.clear();
    f.page = "/Annots [11 0 R]".into();
    f.extra = vec![
        b"<< /Type /Annot /Subtype /Link /Rect [700 700 720 720] /A << /S /GoTo /Next 12 0 R >> >>".to_vec(),
        b"[13 0 R << /S 14 0 R /JS (1) >>]".to_vec(),
        b"<< /S /GoTo /Next 12 0 R >>".to_vec(),
        b"/JavaScript".to_vec(),
    ];
    assert!(only_rule(&f, "pdfx.javascript").iter().any(|a| a.page == Some(0)));
    f.extra[1] = b"[13 0 R]".to_vec();
    clean(&f);
}

#[test]
fn review_trapped_resolves_the_namespace() {
    let mut f = Fixture::new(Level::X4);
    f.xmp = f.xmp.replace("xmlns:pdf=", "xmlns:p=").replace("pdf:Trapped", "p:Trapped");
    f.info = f.info.replace("/Trapped /False", "");
    clean(&f);
    f.info.push_str(" /Trapped /True");
    assert!(!only_rule(&f, "pdfx.trapped").is_empty());
    f.xmp = f.xmp.replace("http://ns.adobe.com/pdf/1.3/", "urn:other");
    clean(&f);
}

#[test]
fn review_zero_area_is_not_a_page_box() {
    for bad in ["10 10 10 100", "10 100 20 100"] {
        let mut f = Fixture::new(Level::X4);
        f.boxes = format!("/MediaBox [0 0 620 820] /TrimBox [{bad}]");
        assert!(!only_rule(&f, "pdfx.page-boxes").is_empty());
        assert!(convert_x4(&f.doc(), None, "Doc", 0).is_err());
    }
}

#[test]
fn review_attachment_outside_bleed_still_blocks_export() {
    let mut f = Fixture::new(Level::X4);
    f.page = "/Annots [11 0 R]".into();
    f.extra = vec![
        b"<< /Type /Annot /Subtype /FileAttachment /Rect [700 700 720 720] /FS << /F (proof) /EF << /F 12 0 R >> >> >>".to_vec(),
        stream("", b"embedded"),
    ];
    assert!(convert_x4(&f.doc(), None, "Doc", 0).unwrap_err().contains("embedded"));
    f.extra[0] = b"<< /Type /Annot /Subtype /FileAttachment /Rect [700 700 720 720] /FS 13 0 R >>".to_vec();
    f.extra.push(b"<< /Type /Filespec /F (proof) /EF << /F 12 0 R >> >>".to_vec());
    assert!(convert_x4(&f.doc(), None, "Doc", 0).unwrap_err().contains("embedded"));
    f.extra[2] = b"<< /Type /Filespec /F (proof) >>".to_vec();
    convert_x4(&f.doc(), None, "Doc", 0).unwrap();
}

#[test]
fn review_empty_xmp_fields_have_one_replacement() {
    let mut f = Fixture::new(Level::X4);
    f.xmp = f
        .xmp
        .replace("Proof", " ")
        .replace(XMP_FIELDS[1], "<xmp:CreateDate/>")
        .replace(XMP_FIELDS[3], "")
        .replace("rdf:about=\"\"", "rdf:about=\"\" xmpMM:DocumentID=\" \"");
    let out = Document::open(convert_x4(&f.doc(), None, "Doc", 0).unwrap()).unwrap();
    let x = super::super::metadata(&out).unwrap();
    for field in ["dc:title", "xmp:CreateDate", "xmpMM:DocumentID"] {
        assert_eq!(x.matches(&format!("<{field}")).count() + x.matches(&format!(" {field}=")).count(), 1, "{x}");
    }
}

#[test]
fn review_null_boxes_are_absent_during_conversion() {
    let mut f = Fixture::new(Level::X4);
    f.boxes.push_str(" /ArtBox null /CropBox 11 0 R");
    f.extra.push(b"null".to_vec());
    convert_x4(&f.doc(), None, "Doc", 0).unwrap();
    f.boxes = "/MediaBox [0 0 620 820] /TrimBox 11 0 R /CropBox null".into();
    convert_x4(&f.doc(), None, "Doc", 0).unwrap();
}

#[test]
fn review_mab_requires_complete_curves_and_table() {
    let mut tag = vec![0; 33];
    tag[..4].copy_from_slice(b"mAB ");
    tag[8..10].copy_from_slice(&[4, 3]);
    for offset in [15, 27, 31] {
        tag[offset] = 32;
    }
    assert!(!holds_transform(&tag).unwrap_or_default());
    tag.resize(184, 0);
    tag[27] = 68;
    tag[31] = 136;
    tag[68..72].fill(2);
    tag[84] = 1;
    for offset in [32, 44, 56, 136, 148, 160, 172] {
        tag[offset..offset + 4].copy_from_slice(b"curv");
    }
    assert!(holds_transform(&tag).unwrap_or_default());
    tag[84] = 2;
    assert!(!holds_transform(&tag).unwrap_or_default());
    tag[84] = 1;
    tag.pop();
    assert!(!holds_transform(&tag).unwrap_or_default());
}

#[test]
fn review_inline_type3_resources_count_for_embedded_fonts() {
    let mut f = Fixture::new(Level::X4);
    f.resources = "/XObject << /F 11 0 R >>".into();
    f.extra = vec![
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /T << /Type /Font /Subtype /Type3 /CharProcs << /A 12 0 R >> /Resources << /Font << /Nested 13 0 R >> >> >> >> >>",
            b"BT /T 10 Tf (A) Tj ET",
        ),
        stream("", b"BT /Nested 10 Tf (A) Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    assert!(only_rule(&f, "pdfx.fonts").iter().any(|a| a.object == Some(13)));
    f.extra[2] = f.font.as_bytes().to_vec();
    clean(&f);
}

#[test]
fn review_unusable_default_does_not_hide_device_rgb() {
    for default in ["[/ICCBased]", "[/ICCBased 11 0 R]", "[/CalRGB <<>>]", "[/CalGray << /WhitePoint [1 1 1] >>]"] {
        let mut f = Fixture::new(Level::X4);
        f.resources = format!("/ColorSpace << /DefaultRGB {default} >>");
        f.content = "1 0 0 rg 0 0 10 10 re f".into();
        f.extra.push(stream("/N 4", b"CMYK"));
        assert!(!only_rule(&f, "pdfx.colour").is_empty(), "{default}");
    }
}

#[test]
fn review_pattern_shading_uses_the_callers_default() {
    let mut f = Fixture::new(Level::X4);
    f.resources = "/ColorSpace << /DefaultRGB [/ICCBased 11 0 R] >> /Pattern << /P 12 0 R >>".into();
    f.extra = vec![
        stream("/N 3", b"RGB"),
        b"<< /Type /Pattern /PatternType 2 /Shading 13 0 R >>".to_vec(),
        b"<< /ShadingType 2 /ColorSpace /DeviceRGB >>".to_vec(),
    ];
    clean(&f);
    f.resources.push_str(" /XObject << /Unmapped 14 0 R >>");
    f.extra.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /Shading << /S 13 0 R >> >>", b"/S sh"));
    assert!(!only_rule(&f, "pdfx.colour").is_empty());
}

#[test]
fn review_page_resources_hide_ancestor_defaults_and_lists() {
    let f = Fixture::new(Level::X4);
    let mut doc = f.doc();
    let mut spaces = Dict::new();
    spaces.set("Cs1", Object::name("DeviceRGB"));
    let mut resources = Dict::new();
    resources.set("ColorSpace", Object::Dict(spaces));
    doc.update_dict(ObjRef::new(2, 0), |d| d.set("Resources", Object::Dict(resources))).unwrap();
    assert!(findings(&doc, Level::X4).is_empty());
    doc.update_dict(ObjRef::new(3, 0), |d| {
        d.remove(b"Resources");
    })
    .unwrap();
    assert!(findings(&doc, Level::X4).iter().any(|f| f.rule == "pdfx.colour"));
}

#[test]
fn review_null_catalog_entries_do_not_prevent_a_copy() {
    let mut f = Fixture::new(Level::X4);
    f.catalog = "/AcroForm null /Perms null /Extensions 11 0 R /Version null /AF null /Names << /EmbeddedFiles null >>".into();
    f.metadata = "/Metadata 11 0 R".into();
    f.extra.push(b"null".to_vec());
    let saved = convert_x4(&f.doc(), None, "Doc", 0).unwrap();
    let doc = Document::open(saved).unwrap();
    assert!(findings(&doc, Level::X4).is_empty());
    f.metadata = "/Metadata 42".into();
    assert!(convert_x4(&f.doc(), None, "Doc", 0).unwrap_err().contains("metadata"));
}

#[test]
fn review_empty_first_field_does_not_duplicate_a_later_title() {
    let mut f = Fixture::new(Level::X4);
    f.xmp = f.xmp.replace(XMP_FIELDS[0], &format!("<dc:title/>{}", XMP_FIELDS[0]));
    let saved = convert_x4(&f.doc(), None, "Fallback", 0).unwrap();
    let doc = Document::open(saved).unwrap();
    let x = super::super::metadata(&doc).unwrap();
    assert_eq!(x.matches("<dc:title").count(), 1);
    assert_eq!(xmp::property(&x, xmp::DC, "title", &[]).as_deref(), Some("Proof"));
}

#[test]
fn an_output_intent_whose_subtype_is_held_by_reference_is_a_print_intent() {
    let mut f = Fixture::new(Level::X4);
    f.intent = f.intent.replace("/S /GTS_PDFX", "/S 11 0 R");
    f.extra.push(b"/GTS_PDFX".to_vec());
    assert!(f.intent.contains("/S 11 0 R"));
    clean(&f);
    // The dialog offers the export with the existing output intent by this.
    assert!(super::super::declared(&f.doc()).pdfx_intent);
}

#[test]
fn javascript_written_into_an_outline_item_is_found() {
    let mut f = Fixture::new(Level::X4);
    f.catalog = "/Outlines 11 0 R".into();
    f.extra = vec![
        b"<< /Type /Outlines /First 12 0 R /Last 12 0 R /Count 1 >>".to_vec(),
        b"<< /Title (Go) /Parent 11 0 R /A << /S /JavaScript /JS (1) >> >>".to_vec(),
    ];
    assert!(!only_rule(&f, "pdfx.javascript").is_empty());
    f.extra[1] = b"<< /Title (Go) /Parent 11 0 R /A << /S /GoTo /D [3 0 R /Fit] /Next << /S /JavaScript /JS (1) >> >> >>".to_vec();
    assert!(!only_rule(&f, "pdfx.javascript").is_empty());
    f.extra[1] = b"<< /Title (Go) /Parent 11 0 R /A << /S /GoTo /D [3 0 R /Fit] >> >>".to_vec();
    clean(&f);
}

#[test]
fn spaces_listed_inside_an_inline_type3_font_are_checked() {
    // Neither the font nor its resources is an object of its own.
    let form = |space: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /T << /Type /Font /Subtype /Type3 /CharProcs << /A 12 0 R >> \
                 /Resources << /ColorSpace << /C {space} >> >> >> >> >>"
            ),
            b"BT /T 10 Tf (A) Tj ET",
        )
    };
    let mut f = Fixture::new(Level::X4);
    f.resources = "/XObject << /F 11 0 R >>".into();
    f.extra = vec![form("/DeviceRGB"), stream("", b"/C cs 1 0 0 sc 0 0 1 1 re f")];
    assert!(only_rule(&f, "pdfx.colour").iter().any(|a| a.object == Some(11)));
    f.extra[0] = form("/DeviceCMYK");
    clean(&f);
}
