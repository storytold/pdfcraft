//! An image or form Apply rewrites keeps no XMP packet of how it looked before (#7981), and an image
//! no other entry that holds or names the picture as it was.

use super::*;

/// A thumbnail payload no other part of the file holds, so finding it in the saved bytes means
/// the packet survived.
const THUMB: &str = "UElDVFVSRU9GVEhFSU1BR0VBU0lUV0FT";

/// An XMP packet whose `xmp:Thumbnails` holds [`THUMB`].
fn thumbnail_packet() -> String {
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:xmpGImg=\"http://ns.adobe.com/xap/1.0/g/img/\">\
         <xmp:Thumbnails><rdf:Alt><rdf:li><xmpGImg:image>{THUMB}</xmpGImg:image></rdf:li></rdf:Alt></xmp:Thumbnails>\
         </rdf:Description></rdf:RDF></x:xmpmeta>"
    )
}

fn image_with_xmp() -> Document {
    one_page(
        b"q 200 0 0 100 0 0 cm /Im Do Q",
        "/XObject << /Im 7 0 R >>",
        vec![
            stream("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Metadata 8 0 R", [123, 234]),
            stream("/Type /Metadata /Subtype /XML", thumbnail_packet().as_bytes()),
        ],
    )
}

/// A mark over half of an image clears the covered pixel in a copy. The copy carries none of the
/// original's `/Metadata`, so its thumbnail, a picture of the pixel the mark covers, is not in the
/// saved file. The image's other half is still drawn.
#[test]
fn a_cleared_image_keeps_no_thumbnail_of_itself() {
    let mut doc = image_with_xmp();
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(before.windows(THUMB.len()).any(|w| w == THUMB.as_bytes()), "the fixture's packet is written before Apply");

    mark(&mut doc, 0, &[[10.0, 10.0, 20.0, 90.0]], "");
    let report = apply(&mut doc, None).unwrap();
    assert_eq!((report.images_cleared, report.images_removed), (1, 0), "{report:?}");

    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(THUMB.len()).any(|w| w == THUMB.as_bytes()), "the image's thumbnail survived Apply");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(named_image(&saved, 0, b"PCRedacted1"), Some(vec![0, 234]));
}

/// The same for a form whose text a mark covers: its rewritten copy carries none of the
/// original's `/Metadata`, so the form's thumbnail, which shows that text, is not in the saved file.
#[test]
fn a_rewritten_form_keeps_no_thumbnail_of_itself() {
    let mut doc = one_page(
        b"/Fm Do",
        "/XObject << /Fm 7 0 R >>",
        vec![
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 100] /Metadata 8 0 R /Resources << /Font << /F1 5 0 R >> >>",
                b"BT /F1 10 Tf 20 60 Td (SECRET) Tj ET",
            ),
            stream("/Type /Metadata /Subtype /XML", thumbnail_packet().as_bytes()),
        ],
    );
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(before.windows(THUMB.len()).any(|w| w == THUMB.as_bytes()), "the fixture's packet is written before Apply");

    mark(&mut doc, 0, &[[0.0, 0.0, 300.0, 100.0]], "");
    assert_eq!(apply(&mut doc, None).map(|r| r.glyphs), Ok(6));

    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(THUMB.len()).any(|w| w == THUMB.as_bytes()), "the form's thumbnail survived Apply");
}

/// A page that draws a 16 × 16 image with `entries` in its dictionary besides those of each kind a
/// mark clears, a mark over its middle, and `extra` from object 9 on (object 8 is an ICC profile).
fn marked_images(entries: &str, extra: &[Vec<u8>]) -> Vec<(&'static str, Document)> {
    let bits = [0xaa; 32];
    let gray: Vec<u8> = (0..=255).collect();
    let rgb: Vec<u8> = (0..=255).flat_map(|k| [k, 255 - k, 90]).collect();
    let jpeg = |samples: &[u8], colour| {
        let mut out = Vec::new();
        ::image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode(samples, 16, 16, colour).unwrap();
        out
    };
    let gray_jpeg = jpeg(&gray, ::image::ExtendedColorType::L8);
    let rgb_jpeg = jpeg(&rgb, ::image::ExtendedColorType::Rgb8);
    let flate = pdfcraft_filters::encode_flate;
    let kinds = [
        ("/ImageMask true", bits.to_vec()),
        ("/ColorSpace /DeviceGray /BitsPerComponent 1", bits.to_vec()),
        (
            "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 16 /Rows 16 >>",
            pdfcraft_filters::encode_g4(&bits, 16, 16).unwrap(),
        ),
        ("/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode", pdfcraft_filters::encode_jbig2(&bits, 16, 16).unwrap()),
        ("/ColorSpace /DeviceGray /BitsPerComponent 8", gray),
        ("/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode", flate(&rgb)),
        ("/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode", gray_jpeg),
        ("/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode", rgb_jpeg.clone()),
        ("/ColorSpace [/ICCBased 8 0 R] /BitsPerComponent 8 /Filter /DCTDecode", rgb_jpeg.clone()),
        ("/ColorSpace [/ICCBased 8 0 R] /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]", flate(&rgb_jpeg)),
    ];
    let page = |(kind, data): (&'static str, Vec<u8>)| {
        let image = stream(&format!("/Type /XObject /Subtype /Image /Width 16 /Height 16 {kind} {entries}"), data);
        let objects = [image, stream("/N 3", icc_profile(b"RGB "))].into_iter().chain(extra.iter().cloned()).collect();
        let mut doc = one_page(b"q 300 0 0 300 0 0 cm /Im0 Do Q", "/XObject << /Im0 7 0 R >>", objects);
        mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
        (kind, doc)
    };
    kinds.into_iter().map(page).collect()
}

/// Whatever entry of an image leads to the picture as it was, its cleared copy leaves it out, so
/// the saved file doesn't hold that picture; one that says how to draw it counts only as a plain value.
#[test]
fn a_cleared_image_keeps_no_entry_that_leads_to_the_original() {
    let picture = stream("", THUMB.as_bytes());
    let file = b"<< /Type /Filespec /F (scan.jpg) /EF << /F 9 0 R >> >>".to_vec();
    let layer = b"<< /Type /OCG /Name (Scan) >>".to_vec();
    for entry in [
        "/PieceInfo << /App << /Private 9 0 R >> >>",
        "/AF [10 0 R]",
        "/OPI << /2.0 << /Type /OPI /Version 2.0 /F 10 0 R >> >>",
        "/Alternates [<< /Image 9 0 R >>]",
        "/Metadata 9 0 R",
        "/Measure << /Type /Measure /Source 9 0 R >>",
        "/PtData [<< /Type /PtData /XPTS 9 0 R >>]",
        "/ID 9 0 R",
        "/Name 9 0 R",
        "/OriginalImage 9 0 R",
        "/DecodeParms << /Original 9 0 R >>",
        "/Interpolate 9 0 R",
        "/Intent 9 0 R",
        "/StructParent 9 0 R",
        "/OC 9 0 R",
        "/OC << /Type /OCMD /OCGs 11 0 R /Original 9 0 R >>",
        "/D 9 0 R",
        "/Decode [0 1 9 0 R]",
    ] {
        for (kind, mut doc) in marked_images(entry, &[picture.clone(), file.clone(), layer.clone()]) {
            // These two have parameters of their own, which a second entry would replace.
            if entry.starts_with("/DecodeParms") && (kind.contains("CCITT") || kind.contains("[/FlateDecode")) {
                continue;
            }
            let case = format!("{kind} {entry}");
            let holds = |bytes: &[u8]| bytes.windows(THUMB.len()).any(|w| w == THUMB.as_bytes());
            assert!(holds(&write_full(&doc, &SaveOptions::default()).unwrap()), "{case}: the picture is in the file before");
            let report = apply(&mut doc, None).unwrap();
            assert_eq!((report.images_cleared, report.images_removed), (1, 0), "{case}: {report:?}");
            assert!(!holds(&write_full(&doc, &SaveOptions::default()).unwrap()), "{case}: the picture is still in the file");
        }
    }
}

/// The cleared copy keeps every entry that says how, or whether, the image is drawn, with the
/// value a reference leads to.
#[test]
fn a_cleared_image_keeps_the_entries_it_is_drawn_by() {
    let inverted = Object::Array([1, 0, 1, 0, 1, 0].map(Object::Int).to_vec());
    let kept = [
        ("/Decode [1 0 1 0 1 0]", inverted.clone()),
        ("/Decode 10 0 R", inverted.clone()),
        ("/Decode [9 0 R 0 1 0 1 0]", inverted.clone()),
        ("/D [1 0 1 0 1 0]", inverted),
        ("/Interpolate true", Object::Bool(true)),
        ("/Interpolate 11 0 R", Object::Bool(true)),
        ("/I true", Object::Bool(true)),
        ("/Intent /Perceptual", Object::name("Perceptual")),
        ("/StructParent 9 0 R", Object::Int(1)),
        ("/OC 12 0 R", Object::Ref(ObjRef::new(12, 0))),
        ("/OC 13 0 R", Object::Ref(ObjRef::new(13, 0))),
    ];
    let extra = [
        b"1".to_vec(),
        b"[1 0 1 0 1 0]".to_vec(),
        b"true".to_vec(),
        b"<< /Type /OCG /Name (Scan) >>".to_vec(),
        b"<< /Type /OCMD /OCGs [12 0 R] /P /AllOn /VE [/Or 12 0 R [/Not 12 0 R]] >>".to_vec(),
    ];
    for (entry, value) in kept {
        for (kind, mut doc) in marked_images(entry, &extra) {
            let space = |doc: &Document, dict: &Dict| dict.get(b"ColorSpace").map(|cs| in_full(doc, cs));
            let was = named_stream(&doc, 0, b"Im0").unwrap().dict;
            let drawn_in = space(&doc, &was);
            let report = apply(&mut doc, None).unwrap();
            assert_eq!((report.images_cleared, report.images_removed), (1, 0), "{kind} {entry}: {report:?}");
            let now = named_stream(&doc, 0, b"PCRedacted1").unwrap().dict;
            let key = entry[1..].split(' ').next().unwrap().as_bytes();
            assert_eq!(now.get(key), Some(&value), "{kind} {entry}");
            for key in [b"Type".as_slice(), b"Subtype", b"Width", b"Height", b"ImageMask", b"BitsPerComponent"] {
                assert_eq!(now.get(key), was.get(key), "{kind} {entry}");
            }
            assert_eq!(space(&doc, &now), drawn_in, "{kind} {entry}");
        }
    }
}

/// A layer the catalog lists is kept by its reference, whatever else it holds: the file keeps the
/// group all the same, and hiding the layer still hides the picture.
#[test]
fn a_cleared_image_stays_in_the_layer_the_catalog_lists() {
    let layer = b"<< /Type /OCG /Name (Scan) /Usage << /Print << /PrintState /OFF >> >> >>".to_vec();
    for (kind, mut doc) in marked_images("/OC 9 0 R", &[layer]) {
        let listed = Dict::from_iter([(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(9, 0))]))]);
        doc.update_dict(ObjRef::new(1, 0), |catalog| catalog.set(b"OCProperties".to_vec(), Object::Dict(listed))).unwrap();
        apply(&mut doc, None).unwrap();
        assert_eq!(named_stream(&doc, 0, b"PCRedacted1").unwrap().dict.get(b"OC"), Some(&Object::Ref(ObjRef::new(9, 0))), "{kind}");
    }
}

/// A group the catalog doesn't list can't be kept with what else it holds, nor left out without changing
/// where the picture shows: the image is removed whole, and nothing of it stays in the file.
#[test]
fn an_image_in_a_layer_that_cannot_be_kept_is_removed_whole() {
    let picture = stream("", THUMB.as_bytes());
    let plain = b"<< /Type /OCG /Name (Scan) >>".to_vec();
    let usage = b"<< /Type /OCG /Name (Scan) /Usage << /Print << /PrintState /OFF >> >> >>".to_vec();
    let original = b"<< /Type /OCG /Name (Scan) /Original 9 0 R >>".to_vec();
    for layer in [
        "11 0 R",
        "12 0 R",
        "<< /Type /OCG /Name (Scan) /Original 9 0 R >>",
        "<< /Type /OCMD /OCGs 11 0 R /P /AllOff >>",
        "<< /Type /OCMD /OCGs [10 0 R 11 0 R] /P /AllOff >>",
        "<< /Type /OCMD /OCGs [10 0 R << /Type /OCG /Original 9 0 R >>] >>",
        "<< /Type /OCMD /OCGs 10 0 R /P 9 0 R >>",
        "<< /Type /OCMD /VE [/Or 10 0 R [/Not 11 0 R]] >>",
        "<< /Type /OCMD /VE [/Not 10 0 R << /Original 9 0 R >>] >>",
    ] {
        let extra = [picture.clone(), plain.clone(), usage.clone(), original.clone()];
        for (kind, mut doc) in marked_images(&format!("/OC {layer}"), &extra) {
            let report = apply(&mut doc, None).unwrap();
            assert_eq!((report.images_cleared, report.images_removed_whole), (0, 1), "{kind} {layer}: {report:?}");
            assert!(!content(&doc, 0).contains(" Do"), "{kind} {layer}");
            let saved = write_full(&doc, &SaveOptions::default()).unwrap();
            assert!(!saved.windows(THUMB.len()).any(|w| w == THUMB.as_bytes()), "{kind} {layer}: the picture is still in the file");
        }
    }
}

/// A group that is null, or a reference to no object, leads nowhere: the copy keeps it as it is.
#[test]
fn a_cleared_image_keeps_a_layer_that_names_no_group() {
    for groups in ["null", "99 0 R"] {
        for (kind, mut doc) in marked_images(
            &format!("/OC << /Type /OCMD /OCGs [9 0 R {groups}] /VE [/Or 9 0 R {groups}] >>"),
            &[b"<< /Type /OCG /Name (Scan) >>".to_vec()],
        ) {
            let layer = named_stream(&doc, 0, b"Im0").unwrap().dict.get(b"OC").cloned();
            assert_eq!(apply(&mut doc, None).unwrap().images_cleared, 1, "{kind} {groups}");
            assert_eq!(named_stream(&doc, 0, b"PCRedacted1").unwrap().dict.get(b"OC"), layer.as_ref(), "{kind} {groups}");
        }
    }
}

/// The colour space and the layer of a copy are paid for like its samples: the least allowance a run gets
/// through with clears the image and keeps its layer, and any smaller one refuses the run.
#[test]
fn an_image_whose_parts_are_past_the_runs_allowance_stops_the_run() {
    let layer = b"<< /Type /OCMD /OCGs [10 0 R 10 0 R] /P /AllOff >>".to_vec();
    let group = b"<< /Type /OCG /Name (Scan) >>".to_vec();
    for entries in ["", "/OC 9 0 R"] {
        for (kind, doc) in marked_images(entries, &[layer.clone(), group.clone()]) {
            let run = |work| {
                let mut doc = doc.clone();
                let report = crate::apply_within(&mut doc, None, pdfcraft_cos::ImageBudget::with_work(work));
                (report, named_stream(&doc, 0, b"PCRedacted1"))
            };
            let too_little = (0..17).rev().fold(0, |work, bit| if run(work + (1 << bit)).0.is_ok() { work } else { work + (1 << bit) });
            let (report, copy) = run(too_little + 1);
            assert_eq!(report.unwrap().images_cleared, 1, "{kind} {entries}");
            assert_eq!(copy.unwrap().dict.contains(b"OC"), !entries.is_empty(), "{kind} {entries}");
            assert!(matches!(run(0).0, Err(crate::RedactError::ImagesPastAllowance)), "{kind} {entries}");
        }
    }
}

/// `o` with every reference in it followed, and a stream as its entries and what it decodes to.
fn in_full(doc: &Document, o: &Object) -> Object {
    let dict = |d: &Dict| {
        let mut full = Dict::new();
        for (key, value) in d.iter().filter(|(key, _)| !matches!(key.as_slice(), b"Length" | b"Filter" | b"DecodeParms")) {
            full.set(key.clone(), in_full(doc, value));
        }
        Object::Dict(full)
    };
    match &*doc.resolve(o) {
        Object::Array(a) => Object::Array(a.iter().map(|o| in_full(doc, o)).collect()),
        Object::Dict(d) => dict(d),
        Object::Stream(s) => Object::Array(vec![dict(&s.dict), Object::Array(s.decoded().unwrap().iter().map(|&b| Object::Int(b.into())).collect())]),
        o => o.clone(),
    }
}

/// The parts of a colour space may lead to the original too: an entry of a profile's stream, of a
/// calibrated space's dictionary or of a tint function. The copy is drawn in the same space without it,
/// so the saved file doesn't hold the original's data.
#[test]
fn a_cleared_images_colour_space_does_not_lead_to_the_original() {
    let shades: Vec<u8> = (0..=255).collect();
    let colours: Vec<u8> = (0..=255).flat_map(|k| [k, 255 - k, 90]).collect();
    let jpeg = |samples: &[u8], colour| {
        let mut out = Vec::new();
        ::image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode(samples, 16, 16, colour).unwrap();
        out
    };
    let gray = ("/Filter /DCTDecode", jpeg(&shades, ::image::ExtendedColorType::L8));
    let rgb = ("/Filter /DCTDecode", jpeg(&colours, ::image::ExtendedColorType::Rgb8));
    let flate = |samples: &[u8]| ("/Filter /FlateDecode", pdfcraft_filters::encode_flate(samples));
    let (flate_gray, flate_rgb) = (flate(&shades), flate(&colours));

    // `@` is where the entry that leads to the original goes.
    let cal = "<< /WhitePoint [0.95 1 1.09] /Gamma [2.2 2.2 2.2] /Matrix [1 0 0 0 1 0 0 0 1] @ >>";
    let profile = |entries: &'static str| (entries, icc_profile(b"RGB "));
    let table = |entries: &'static str| (entries, colours.clone());
    let tint = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 0.5 0] /N 1 @ >>";
    let none = ("", Vec::new());
    let cases = [
        ("[/ICCBased 8 0 R]".to_string(), &rgb, profile("/N 3 /Alternate /DeviceRGB /Range [0 1 0 1 0 1] @")),
        ("[/ICCBased 8 0 R]".to_string(), &rgb, profile("/N 3 /Alternate [/CalRGB << /WhitePoint [1 1 1] @ >>]")),
        ("[/ICCBased 8 0 R]".to_string(), &rgb, profile("/N 3 /DecodeParms << /Predictor 1 @ >>")),
        ("[/ICCBased 8 0 R @@]".to_string(), &rgb, profile("/N 3")),
        (format!("[/CalRGB {cal}]"), &rgb, none.clone()),
        ("[/CalGray << /WhitePoint [0.95 1 1.09] /Gamma 2.2 @ >>]".to_string(), &gray, none.clone()),
        ("[/ICCBased 8 0 R]".to_string(), &flate_rgb, profile("/N 3 @")),
        (format!("[/CalRGB {cal}]"), &flate_rgb, none.clone()),
        ("[/Lab << /WhitePoint [0.95 1 1.09] /Range [-90 90 -90 90] @ >>]".to_string(), &flate_rgb, none.clone()),
        ("[/DeviceRGB @@]".to_string(), &flate_rgb, none.clone()),
        ("[/Indexed [/ICCBased 8 0 R] 1 <FF0000 00FF00>]".to_string(), &flate_gray, profile("/N 3 @")),
        ("[/Indexed /DeviceRGB 255 8 0 R]".to_string(), &flate_gray, table("@")),
        (format!("[/Indexed [/DeviceN [/Spot] /DeviceRGB {tint} << /Colorants << @ >> >>] 1 <00FF>]"), &flate_gray, none.clone()),
        (format!("[/Separation /Spot /DeviceRGB {tint}]"), &flate_gray, none.clone()),
        (
            format!("[/Separation /Spot [/CalRGB {cal}] << /FunctionType 3 /Domain [0 1] /Bounds [] /Encode [0 1] /Functions [{tint}] >>]"),
            &flate_gray,
            none.clone(),
        ),
        (
            "[/Separation /Spot /DeviceGray 8 0 R]".to_string(),
            &flate_gray,
            ("/FunctionType 4 /Domain [0 1] /Range [0 1] @", b"{ 1 exch sub }".to_vec()),
        ),
    ];
    for (space, (filter, data), (entries, part)) in &cases {
        let case = format!("{space} {filter} {entries}");
        // The page with `leak` where the case has room for it, once the mark is applied.
        let applied = |leak: &str| {
            let fill = |text: &str| text.replace("@@", if leak.is_empty() { "" } else { "7 0 R" }).replace('@', leak);
            let image = format!("/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace {} {filter}", fill(space));
            let objects = vec![stream(&image, data), stream(&fill(entries), part)];
            let mut doc = one_page(b"q 300 0 0 300 0 0 cm /Im0 Do Q", "/XObject << /Im0 7 0 R >>", objects);
            let was = named_stream(&doc, 0, b"Im0").unwrap().dict.get(b"ColorSpace").filter(|_| leak.is_empty()).map(|cs| in_full(&doc, cs));
            mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
            let report = apply(&mut doc, None).unwrap();
            assert_eq!((report.images_cleared, report.images_removed), (1, 0), "{case}: {report:?}");
            let file = write_full(&doc, &SaveOptions::default()).unwrap();
            let saved = Document::open(Arc::new(file.clone())).unwrap();
            let copy = named_stream(&saved, 0, b"PCRedacted1").unwrap();
            // Looked for first: a space that still led to the image would lead back to itself.
            let holds = file.windows(24).any(|w| w == &data[data.len() / 2..][..24]);
            assert!(!holds, "{case} {leak}: the original's data is in the file");
            (copy.decoded().unwrap(), in_full(&saved, copy.dict.get(b"ColorSpace").unwrap()), was)
        };
        let (samples, drawn_in, was) = applied("");
        // Attributes of a DeviceN space say how to preview it, not how to draw it.
        if !space.contains("/DeviceN") {
            assert_eq!(Some(&drawn_in), was.as_ref(), "{case}: a space with nothing else in it stays as it is");
        }
        for leak in ["/OriginalImage 7 0 R", "/Metadata 7 0 R", "/PieceInfo << /App << /Private [7 0 R] >> >>"] {
            let (now, space, _) = applied(leak);
            assert_eq!((&now, &space), (&samples, &drawn_in), "{case} {leak}: the picture and its colours");
        }
    }
}

/// Images that share a profile still do once they are cleared, on every page: one clean copy.
#[test]
fn cleared_images_go_on_sharing_a_profile() {
    let samples = [200; 3 * 16 * 16];
    for entries in ["/N 3 /Alternate /DeviceRGB", "/N 3 /OriginalImage 7 0 R"] {
        let image = |_| stream("/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace [/ICCBased 5 0 R]", samples);
        let page = |k: usize| {
            let names: String = (0..4).map(|n| format!("/Im{n} {} 0 R ", 6 + 4 * k + n)).collect();
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 14 0 R /Resources << /XObject << {names} >> >> >>").into_bytes()
        };
        let content = b"q 300 0 0 300 0 0 cm /Im0 Do /Im1 Do /Im2 Do /Im3 Do Q";
        let first = [b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(), page(0), page(1)];
        let objects = first.into_iter().chain([stream(entries, icc_profile(b"RGB "))]).chain((0..8).map(image)).chain([stream("", content)]);
        let mut doc = pdf(objects.collect());
        mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
        mark(&mut doc, 1, &[[125.0, 125.0, 175.0, 175.0]], "");
        assert_eq!(apply(&mut doc, None).unwrap().images_cleared, 8, "{entries}");
        let profile = |page, name: &[u8]| {
            let space = named_stream(&doc, page, name).unwrap().dict.get(b"ColorSpace").cloned();
            space.unwrap().as_array().unwrap()[1].as_ref().unwrap()
        };
        let used: std::collections::HashSet<ObjRef> =
            (0..2).flat_map(|page| [b"PCRedacted1", b"PCRedacted2", b"PCRedacted3", b"PCRedacted4"].map(|name| profile(page, name))).collect();
        assert_eq!(used.len(), 1, "{entries}: {used:?}");
    }
}

/// Parts that name themselves, over and over, end: the picture is still cleared, unless its layer does.
#[test]
fn a_cleared_images_colour_space_or_layer_that_names_itself_ends() {
    let again = "8 0 R ".repeat(9);
    for (space, part) in [
        ("[/ICCBased 8 0 R]", stream("/N 3 /Alternate [/ICCBased 8 0 R] /OriginalImage 7 0 R", icc_profile(b"RGB "))),
        ("[/CalRGB 8 0 R]", b"<< /WhitePoint [1 1 1] /Alternate [/CalRGB 8 0 R] >>".to_vec()),
        ("[/Lab 8 0 R]", format!("<< /Functions [{again}] /OriginalImage 7 0 R >>").into_bytes()),
        ("[/Lab 8 0 R]", stream(&format!("/Functions [{again}]"), "")),
    ] {
        for (layer, cleared) in [("", 1), ("/OC << /Type /OCMD /VE 9 0 R >>", 0)] {
            let image = format!("/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace {space} {layer}");
            let expression = format!("[/Or {}]", "9 0 R ".repeat(9)).into_bytes();
            let objects = vec![stream(&image, [200; 3 * 16 * 16]), part.clone(), expression];
            let mut doc = one_page(b"q 300 0 0 300 0 0 cm /Im0 Do Q", "/XObject << /Im0 7 0 R >>", objects);
            mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
            assert_eq!(apply(&mut doc, None).unwrap().images_cleared, cleared, "{space} {layer}");
        }
    }
}

/// Whether a stream of `doc` holds `part`, as stored or decoded.
fn a_stream_holds(doc: &Document, part: &[u8]) -> bool {
    let holds = |data: &[u8]| data.windows(part.len()).any(|w| w == part);
    doc.scan_objects().any(|(_, object)| matches!(&*object, Object::Stream(s) if holds(&s.raw) || s.decoded().is_ok_and(|d| holds(&d))))
}

/// What a part of a colour space holds may be the original too, or end with it: the image itself, or a
/// copy, as a profile, a lookup table or a function. Only data of the part's own kind and length is kept,
/// and an image whose space needs another is removed whole.
#[test]
fn a_cleared_images_colour_space_does_not_hold_the_original() {
    let samples: Vec<u8> = (1..=32 * 32).map(|k: u32| (k * k).wrapping_mul(0x9E37_79B1).to_be_bytes()[0]).collect();
    let with_samples = |part: &[u8]| [part, &samples].concat();
    let hex = |data: &[u8]| data.iter().map(|b| format!("{b:02x}")).collect::<String>().into_bytes();
    let with_samples_in_hex = |part: &[u8]| [part, &hex(&samples)].concat();
    let table: Vec<u8> = (0..=255).collect();
    let profile = icc_profile(b"GRAY");
    let sampled = "/FunctionType 0 /Domain [0 1] /Range [0 1] /Size [256] /BitsPerSample 8";
    let calculator = "/FunctionType 4 /Domain [0 1] /Range [0 1]";
    let stitched = "[/Separation /Spot /DeviceGray << /FunctionType 3 /Domain [0 1] /Bounds [] /Encode [0 1] /Functions [8 0 R] >>]";
    let kept = [
        ("[/ICCBased 8 0 R]", stream("/N 1 /Functions [7 0 R]", &profile)),
        ("[/ICCBased 8 0 R]", stream("/N 1 /Functions [9 0 R]", &profile)),
        ("[/ICCBased 8 0 R]", stream("/N 1 /Alternate [/Indexed /DeviceGray 255 9 0 R]", &profile)),
        ("[/ICCBased 8 0 R]", stream("/N 1", with_samples(&profile))),
        ("[/ICCBased 8 0 R]", stream("/N 1", &samples)),
        ("[/CalGray << /WhitePoint [1 1 1] /Functions [9 0 R] >>]", b"null".to_vec()),
        ("[/Lab << /WhitePoint [1 1 1] /Functions [9 0 R] >>]", b"null".to_vec()),
        ("[/Indexed /DeviceGray 255 8 0 R]", stream("", with_samples(&table))),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(sampled, with_samples(&table))),
        (stitched, stream(sampled, with_samples(&table))),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(&format!("{calculator} /Functions [9 0 R]"), "{ 1 exch sub }")),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(calculator, with_samples(b"{ 1 exch sub { } if } "))),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(calculator, with_samples_in_hex(b"{ 1 exch sub } % "))),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(calculator, [&with_samples_in_hex(b"{ 1 % "), b"\n exch sub }".as_slice()].concat())),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(calculator, [&with_samples_in_hex(b"% "), b"\n{ 1 exch sub }".as_slice()].concat())),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(calculator, [&with_samples_in_hex(b" % "), b"\r\n{ 1 exch sub }".as_slice()].concat())),
        ("[/Indexed /DeviceGray 255 8 0 R]", stream("/Filter /ASCIIHexDecode", with_samples(ascii_hex(&table).as_slice()))),
        ("[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 /Functions [9 0 R] >>]", b"null".to_vec()),
    ];
    let removed = [
        ("[/ICCBased 7 0 R]", b"null".to_vec()),
        ("[/Indexed /DeviceGray 255 7 0 R]", b"null".to_vec()),
        ("[/Indexed /DeviceGray /Many 9 0 R]", b"null".to_vec()),
        ("[/Separation /Spot /DeviceGray 7 0 R]", b"null".to_vec()),
        ("[/Separation /Spot /DeviceGray 9 0 R]", b"null".to_vec()),
        ("[/Separation /Spot /DeviceGray 8 0 R]", stream(calculator, with_samples(b"{ 1 "))),
        (stitched, stream(calculator, &samples)),
    ];
    let cases = kept.iter().map(|case| (case, 1)).chain(removed.iter().map(|case| (case, 0)));
    for ((space, part), cleared) in cases {
        let components = if space.contains("/Lab") { 3 } else { 1 };
        let image = format!("/Type /XObject /Subtype /Image /Width {} /Height 32 /BitsPerComponent 8 /ColorSpace {space}", 32 / components);
        let picture = samples.get(..32 / components * components * 32).unwrap();
        let mut doc = one_page(
            b"q 300 0 0 300 0 0 cm /Im0 Do Q",
            "/XObject << /Im0 7 0 R >>",
            vec![stream(&image, picture), part.clone(), stream("", &samples)],
        );
        mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
        let case = format!("{space} {}", String::from_utf8_lossy(part.split(|&b| b == b'\n').next().unwrap()));
        let report = apply(&mut doc, None).unwrap();
        assert_eq!((report.images_cleared, report.images_removed_whole), (cleared, 1 - cleared), "{case}: {report:?}");
        let saved = Document::open(Arc::new(write_full(&doc, &SaveOptions::default()).unwrap())).unwrap();
        // From under the mark, so the cleared copy itself doesn't hold them.
        let marked = &picture[14 * 32 + 14..][..4];
        let holds = a_stream_holds(&saved, marked) || a_stream_holds(&saved, &hex(marked));
        assert!(!holds, "{case}: the original's samples are in the file");
    }
}

/// A space too large to copy takes its image with it, and nothing half copied is left for the next image:
/// one of many functions, and one that names a function of many numbers or entries over and over.
#[test]
fn a_colour_space_past_the_limit_does_not_spoil_a_shared_part() {
    let samples = [200; 16 * 16];
    let image =
        |space: &str| stream(&format!("/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace {space}"), samples);
    let numbers = format!("/C0 [{}]", "0 ".repeat(30_000));
    let entries: String = (0..30_000).map(|k| format!("/K{k} 0 ")).collect();
    for (functions, function) in [(70_000, ""), (30_000, &numbers), (5_000, &entries)] {
        let many = format!("<< /FunctionType 3 /Domain [0 1] /Bounds [] /Encode [0 1] /Functions [{}] >>", "10 0 R ".repeat(functions));
        let function = format!("<< /FunctionType 2 /Domain [0 1] /N 1 {function} /Metadata 7 0 R >>");
        let mut doc = one_page(
            b"q 300 0 0 300 0 0 cm /Im0 Do /Im1 Do Q",
            "/XObject << /Im0 7 0 R /Im1 8 0 R >>",
            vec![
                image("[/Separation /Spot [/ICCBased 11 0 R] 9 0 R]"),
                image("[/ICCBased 11 0 R]"),
                many.into_bytes(),
                function.into_bytes(),
                stream("/N 1 /Metadata 7 0 R", icc_profile(b"GRAY")),
            ],
        );
        mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
        let report = apply(&mut doc, None).unwrap();
        assert_eq!((report.images_cleared, report.images_removed_whole), (1, 1), "{functions}: {report:?}");
        let space = named_stream(&doc, 0, b"PCRedacted1").unwrap().dict.get(b"ColorSpace").map(|cs| in_full(&doc, cs));
        let profile = &space.as_ref().unwrap().as_array().unwrap()[1].as_array().unwrap()[0];
        assert_eq!(profile.as_dict().unwrap().int(b"N"), Some(1), "{functions}");
    }
}

/// A layer that names a group of many intents, or an expression of many operands, over and over is neither
/// read to its end nor copied that large: it takes its image with it.
#[test]
fn a_layer_past_the_limit_takes_its_image_with_it() {
    let intents = |times| format!("<< /Type /OCG /Name (Scan) /Intent [{}] >>", "/View ".repeat(times));
    let operands = |operand: &str, times| format!("[/Or {}]", operand.repeat(times));
    let layers = [
        ("/OCGs [", 3, intents(3)),
        ("/OCGs [", 30_000, intents(30_000)),
        ("/VE [/And ", 3, operands("10 0 R ", 3)),
        ("/VE [/And ", 3_000, operands("10 0 R ", 3_000)),
        ("/VE [/And ", 3_000, operands("0 ", 3_000)),
    ];
    for (names, times, part) in layers {
        let image = "/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace /DeviceGray /OC 8 0 R";
        let layer = format!("<< /Type /OCMD {names}{}] >>", "9 0 R ".repeat(times)).into_bytes();
        let group = b"<< /Type /OCG /Name (Scan) >>".to_vec();
        let objects = vec![stream(image, [200; 16 * 16]), layer, part.into_bytes(), group];
        let mut doc = one_page(b"q 300 0 0 300 0 0 cm /Im0 Do Q", "/XObject << /Im0 7 0 R >>", objects);
        mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
        let report = apply(&mut doc, None).unwrap();
        assert_eq!((report.images_cleared, report.images_removed_whole), if times == 3 { (1, 0) } else { (0, 1) }, "{names} {times}");
        let layer = named_stream(&doc, 0, b"PCRedacted1").and_then(|copy| copy.dict.get(b"OC").cloned());
        assert_eq!(layer, (times == 3).then(|| Object::Ref(ObjRef::new(8, 0))), "{names} {times}");
    }
}

/// An image whose profile can't be read is still cleared in place, in the space readers fall back to: the
/// profile's `/Alternate` when it has as many components, else the device space.
#[test]
fn a_cleared_image_with_a_damaged_profile_falls_back_as_readers_do() {
    let lab = "[/Lab << /WhitePoint [1 1 1] >>]";
    for (n, alternate, expected) in [(1, "/DeviceGray", None), (3, lab, Some("Lab")), (3, "/DeviceGray", None), (4, "/Missing", None)] {
        for damaged in [stream("/Filter /FlateDecode @", "not Flate"), stream("@", ""), stream("@", [7; 200])] {
            let entries = format!("/N {n} /Alternate {alternate} /Metadata 7 0 R");
            let part = String::from_utf8(damaged).map_or_else(|e| e.into_bytes(), |text| text.replace('@', &entries).into_bytes());
            let image = "/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace [/ICCBased 8 0 R]";
            let mut doc = one_page(b"q 300 0 0 300 0 0 cm /Im0 Do Q", "/XObject << /Im0 7 0 R >>", vec![stream(image, vec![200; n * 16 * 16]), part]);
            mark(&mut doc, 0, &[[125.0, 125.0, 175.0, 175.0]], "");
            assert_eq!(apply(&mut doc, None).unwrap().images_cleared, 1, "{entries}");
            let space = named_stream(&doc, 0, b"PCRedacted1").unwrap().dict.get(b"ColorSpace").cloned().unwrap();
            let family = space.as_array().map_or(&space, |a| &a[0]).as_name().unwrap().to_vec();
            let device = ["DeviceGray", "", "DeviceRGB", "DeviceCMYK"][n - 1];
            assert_eq!(String::from_utf8(family).unwrap(), expected.unwrap_or(device), "{entries}");
        }
    }
}
