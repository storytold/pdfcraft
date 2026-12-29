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
        "/D 9 0 R",
        "/Decode [0 1 9 0 R]",
    ] {
        for (kind, mut doc) in marked_images(entry, &[picture.clone(), file.clone()]) {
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
    ];
    let extra = [b"1".to_vec(), b"[1 0 1 0 1 0]".to_vec(), b"true".to_vec(), b"<< /Type /OCG /Name (Scan) >>".to_vec()];
    for (entry, value) in kept {
        for (kind, mut doc) in marked_images(entry, &extra) {
            let was = named_stream(&doc, 0, b"Im0").unwrap().dict;
            let report = apply(&mut doc, None).unwrap();
            assert_eq!((report.images_cleared, report.images_removed), (1, 0), "{kind} {entry}: {report:?}");
            let now = named_stream(&doc, 0, b"PCRedacted1").unwrap().dict;
            let key = entry[1..].split(' ').next().unwrap().as_bytes();
            assert_eq!(now.get(key), Some(&value), "{kind} {entry}");
            for key in [b"Type".as_slice(), b"Subtype", b"Width", b"Height", b"ImageMask", b"BitsPerComponent", b"ColorSpace"] {
                assert_eq!(now.get(key), was.get(key), "{kind} {entry}");
            }
        }
    }
}
