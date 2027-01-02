use std::sync::Arc;

use pdfcraft_cos::{SaveOptions, write_full};

use super::*;

fn reopen(doc: &Document) -> Document {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    hayro_syntax::Pdf::new(bytes.clone()).expect("parses");
    Document::open(Arc::new(bytes)).unwrap()
}

fn pages(doc: &Document) -> Vec<Dict> {
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let kids = doc.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap().clone();
    kids.iter().map(|k| doc.resolve(k).as_dict().cloned().unwrap()).collect()
}

fn media(d: &Dict) -> Vec<f64> {
    d.get(b"MediaBox").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect()
}

/// A tiny PNG: 4×2 RGBA with one transparent pixel, 144 dpi.
fn png_bytes(alpha: bool) -> Vec<u8> {
    let layout = if alpha { craft_image_codecs::ChannelLayout::Rgba } else { craft_image_codecs::ChannelLayout::Rgb };
    let n = if alpha { 4 } else { 3 };
    let mut data = vec![200u8; 8 * n];
    if alpha {
        data[3] = 0;
    }
    let mut img = craft_image_codecs::Image::from_u8(4, 2, layout, data).unwrap();
    img.meta.dpi = Some((144.0, 144.0));
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
}

/// A minimal baseline JPEG header (SOI, JFIF at 300 dpi, SOF0 3×2 RGB, EOI). Only the headers
/// matter: the data is embedded as is.
fn jpeg_bytes() -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8];
    v.extend_from_slice(&[0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 1, 0x01, 0x2C, 0x01, 0x2C, 0, 0]);
    v.extend_from_slice(&[0xFF, 0xC0, 0, 17, 8, 0, 2, 0, 3, 3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    v.extend_from_slice(&[0xFF, 0xD9]);
    v
}

#[test]
fn blank_documents() {
    let doc = reopen(&blank(612.0, 792.0, 3).unwrap());
    assert_eq!(pages(&doc).len(), 3);
    assert_eq!(media(&pages(&doc)[0]), [0.0, 0.0, 612.0, 792.0]);
    assert!(blank(1.0, 792.0, 1).is_err() && blank(612.0, 792.0, 0).is_err());
}

#[test]
fn images_become_pages_at_their_resolution() {
    let doc =
        from_images(&[("photo.png".into(), png_bytes(true)), ("scan.jpg".into(), jpeg_bytes()), ("flat.png".into(), png_bytes(false))]).unwrap();
    let doc = reopen(&doc);
    let p = pages(&doc);
    assert_eq!(p.len(), 3);
    // 4×2 px at 144 dpi → 2×1 pt; 3×2 px at 300 dpi → 0.72×0.48 pt.
    let m0 = media(&p[0]);
    assert!((m0[2] - 2.0).abs() < 0.01 && (m0[3] - 1.0).abs() < 0.01, "{m0:?}");
    let m1 = media(&p[1]);
    assert!((m1[2] - 0.72).abs() < 0.01, "{m1:?}");
    let img = |d: &Dict| {
        let x = doc.resolve(d.get(b"Resources").unwrap());
        let xo = doc.resolve(x.as_dict().unwrap().get(b"XObject").unwrap());
        doc.resolve(xo.as_dict().unwrap().get(b"Im0").unwrap()).as_dict().cloned().unwrap()
    };
    assert!(img(&p[0]).contains(b"SMask"), "transparency is kept");
    assert!(!img(&p[2]).contains(b"SMask"));
    assert_eq!(img(&p[1]).name(b"Filter"), Some(&b"DCTDecode"[..]));
    assert_eq!(img(&p[1]).name(b"ColorSpace"), Some(&b"DeviceRGB"[..]));
    let title = doc.resolve(doc.trailer().get(b"Info").unwrap());
    assert_eq!(title.as_dict().unwrap().get(b"Title").unwrap().as_string().unwrap().to_text(), "photo");
    assert!(matches!(from_images(&[("x.gif".into(), b"GIF89a".to_vec())]), Err(CreateError::Image(..))));
}

#[test]
fn image_resolution_override_changes_size_without_resampling() {
    let images = [("photo.png".into(), png_bytes(true)), ("scan.jpg".into(), jpeg_bytes())];
    for (dpi, sizes) in [(72.0, [(4.0, 2.0), (3.0, 2.0)]), (300.0, [(0.96, 0.48), (0.72, 0.48)])] {
        let doc = reopen(&from_images_with_resolution(&images, ImageResolution::Dpi(dpi)).unwrap());
        for (page, size) in pages(&doc).iter().zip(sizes) {
            let m = media(page);
            assert!((m[2] - size.0).abs() < 0.001 && (m[3] - size.1).abs() < 0.001);
            let res = doc.resolve(page.get(b"Resources").unwrap());
            let xo = doc.resolve(res.as_dict().unwrap().get(b"XObject").unwrap());
            let img = doc.resolve(xo.as_dict().unwrap().get(b"Im0").unwrap());
            let Object::Stream(stream) = &*img else { panic!("expected an image stream") };
            if stream.dict.name(b"Filter") == Some(&b"DCTDecode"[..]) {
                assert_eq!(*stream.raw, jpeg_bytes());
            } else {
                assert_eq!(stream.dict.int(b"Width"), Some(4));
                assert_eq!(stream.dict.int(b"Height"), Some(2));
                assert!(stream.dict.contains(b"SMask"));
            }
        }
    }
    for dpi in [0.0, -1.0, f64::NAN, f64::INFINITY, 1201.0] {
        assert!(matches!(from_images_with_resolution(&images, ImageResolution::Dpi(dpi)), Err(CreateError::Invalid(_))));
    }
}

#[test]
fn text_is_wrapped_and_paginated() {
    let long: String = (0..200).map(|i| format!("Line {i} of a plain text file\n")).collect();
    let doc = reopen(&from_text("notes", &format!("{long}\u{c}After a form feed"), LETTER, 11.0).unwrap());
    let p = pages(&doc);
    assert!(p.len() >= 5, "{} pages", p.len());
    let content = |d: &Dict| {
        let c = doc.resolve(d.get(b"Contents").unwrap());
        let Object::Stream(s) = &*c else { panic!() };
        String::from_utf8_lossy(&s.decoded().unwrap()).into_owned()
    };
    assert!(content(&p[0]).contains("(Line 0 of a plain text file) Tj"));
    assert!(content(p.last().unwrap()).contains("(After a form feed) Tj"), "a form feed starts a page");
}

#[test]
fn text_of_many_form_feeds_makes_its_pages_in_linear_time() {
    // Each form feed starts a page: adding each to the page tree copied all the pages before it,
    // which made forty thousand of them take over a minute in a debug build, against about two
    // seconds when the tree is written once.
    let text = "x\u{c}".repeat(40_000);
    let start = std::time::Instant::now();
    let doc = from_text("many", &text, LETTER, 11.0).unwrap();
    let took = start.elapsed();
    let tree = doc.get(doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap());
    let tree = tree.as_dict().unwrap();
    assert_eq!(tree.get(b"Kids").and_then(|k| k.as_array()).map(|a| a.len()), Some(40_001));
    assert_eq!(tree.int(b"Count"), Some(40_001));
    assert!(took < std::time::Duration::from_secs(30), "{took:?}");
    // Blank documents and pages made from images keep their pages, in order.
    let doc = reopen(&blank(200.0, 300.0, 3).unwrap());
    assert_eq!(pages(&doc).len(), 3);
    let doc = reopen(&from_images(&[("a.png".into(), png_bytes(false)), ("b.png".into(), png_bytes(true))]).unwrap());
    assert_eq!(pages(&doc).len(), 2);
}

#[test]
fn text_keeps_leading_spaces_and_tabs() {
    let doc = reopen(&from_text("t", "    indented\n\ttabbed\nplain", LETTER, 11.0).unwrap());
    let p = pages(&doc);
    let c = doc.resolve(p[0].get(b"Contents").unwrap());
    let Object::Stream(s) = &*c else { panic!() };
    let content = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
    assert!(content.contains("(    indented) Tj"), "{content}");
    assert!(content.contains("(    tabbed) Tj"), "{content}");
    assert!(content.contains("(plain) Tj"), "{content}");
}

/// Text Helvetica can't draw is refused with its line and character, never set as `?`; text
/// PdfCraft generates writes such characters as [U+XXXX] and says so.
#[test]
fn text_helvetica_cannot_draw_is_refused_or_escaped() {
    let err = from_text("notes", "Café —\tok\r\n\u{c}第二页 notes", LETTER, 11.0).unwrap_err();
    let CreateError::Invalid(msg) = &err else { panic!("{err:?}") };
    assert!(msg.contains("(line 2)") && msg.contains("\"第\" (U+7B2C)") && msg.contains("Cyrillic letters"), "{msg}");
    // Western European text, tabs, CRLF and form feeds included, still converts.
    from_text("notes", "Café —\tok\r\n\u{c}Seite zwei: Grüße", LETTER, 11.0).unwrap();
    let (doc, escaped) = from_text_escaped("Summary of Comments on 报告.pdf", "Comment: 签名 ok\nPage 2", LETTER, 11.0).unwrap();
    assert_eq!(escaped, 2);
    let doc = reopen(&doc);
    let p = pages(&doc);
    let c = doc.resolve(p[0].get(b"Contents").unwrap());
    let Object::Stream(s) = &*c else { panic!() };
    let shown = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
    assert!(shown.contains("(Comment: [U+7B7E][U+540D] ok) Tj") && shown.contains(&format!("({ESCAPED_NOTE}) Tj")), "{shown}");
    assert!(!shown.contains('?'), "{shown}");
    // Nothing to escape: no note.
    let (doc, escaped) = from_text_escaped("r", "Plain report", LETTER, 11.0).unwrap();
    assert_eq!(escaped, 0);
    let p = pages(&doc);
    let Object::Stream(s) = &*doc.resolve(p[0].get(b"Contents").unwrap()) else { panic!() };
    assert!(!String::from_utf8_lossy(&s.decoded().unwrap()).contains("U+XXXX"));
}

/// The decoded content of each page.
fn page_contents(doc: &Document) -> Vec<String> {
    pages(doc)
        .iter()
        .map(|p| {
            let Object::Stream(s) = &*doc.resolve(p.get(b"Contents").unwrap()) else { panic!("no content stream") };
            String::from_utf8_lossy(&s.decoded().unwrap()).into_owned()
        })
        .collect()
}

/// The text each page shows, read back through its font's `ToUnicode`, one line per `Tj`.
fn page_text(doc: &Document, page: &Dict) -> Vec<String> {
    let res = doc.resolve(page.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let fonts = doc.resolve(res.get(b"Font").unwrap()).as_dict().cloned().unwrap();
    let font = doc.resolve(fonts.get(b"F1").unwrap()).as_dict().cloned().unwrap();
    let metrics = pdfcraft_fonts::pdf::Metrics::from_dict(doc, &font);
    let Object::Stream(s) = &*doc.resolve(page.get(b"Contents").unwrap()) else { panic!("no content stream") };
    let content = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
    content
        .split("> Tj")
        .filter_map(|part| part.rsplit_once('<').map(|(_, hex)| hex))
        .map(|hex| {
            let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
            metrics.decode(&bytes)
        })
        .collect()
}

const PANGRAM: &str = "Жълтата дюля беше щастлива, че пухът, който цъфна, замръзна като гьон.";

/// Cyrillic text was refused (Helvetica can't draw it). Text with letters Helvetica lacks is set
/// in the bundled Inter face when that draws all of it, its Latin lines too, with Helvetica's
/// page, margins, line height, wrapping, tabs and form feeds; it reads back as typed.
#[test]
fn text_with_cyrillic_is_set_in_the_bundled_face() {
    let long: String = (0..120).map(|i| format!("Ред {i}: {PANGRAM}\n")).collect();
    let text = format!("{long}\tТаб, „кавички“, № 5 и Ελληνικά\u{c}Нова страница");
    let doc = reopen(&from_text("бележки", &text, LETTER, 11.0).unwrap());
    let fonts: Vec<_> = doc.scan_objects().filter_map(|(_, o)| o.as_dict().and_then(|d| d.name(b"BaseFont").map(<[u8]>::to_vec))).collect();
    assert!(fonts.iter().any(|f| f == b"Inter") && !fonts.iter().any(|f| f == b"Helvetica"), "{fonts:?}");
    let programs = doc.scan_objects().filter(|(_, o)| matches!(o.as_ref(), Object::Stream(s) if s.dict.get(b"PCFullFont").is_some())).count();
    assert_eq!(programs, 1, "one copy of the face for every page");
    let p = pages(&doc);
    let contents = page_contents(&doc);
    assert!(p.len() >= 4, "{} pages", p.len());
    assert_eq!(media(&p[0]), [0.0, 0.0, 612.0, 792.0]);
    // The same page set-up as Helvetica's: 11 pt, 1.25 line height, 1-inch margins.
    assert!(contents[0].starts_with("BT /F1 11 Tf 13.750 TL 72 709.000 Td\n<"), "{}", contents[0]);
    assert!(contents.iter().all(|c| !c.contains('?') && !c.contains("[U+")));
    // Each line fits between the margins in Inter's widths, and long lines wrap.
    let lines: Vec<String> = p.iter().flat_map(|page| page_text(&doc, page)).collect();
    assert!(lines.len() > 120, "{} lines", lines.len());
    assert!(lines.iter().all(|l| pdfcraft_fonts::inter_width(l, 11.0) <= 612.0 - 144.0 + 1e-6), "{lines:?}");
    let joined = lines.join(" ");
    assert!(joined.contains("Ред 0: Жълтата дюля") && joined.contains("Ред 119:"), "{joined}");
    assert!(joined.contains("    Таб, „кавички“, № 5 и Ελληνικά"), "a tab is four spaces: {joined}");
    assert_eq!(page_text(&doc, p.last().unwrap()), ["Нова страница"], "a form feed starts a page");
    // As many lines on a page as in Helvetica.
    let latin: String = (0..120).map(|i| format!("Row {i}\n")).collect();
    let cyrillic: String = (0..120).map(|i| format!("Ред {i}\n")).collect();
    let per_page =
        |text: &str| page_contents(&from_text("t", text, LETTER, 11.0).unwrap()).iter().map(|c| c.matches("Tj T*").count()).collect::<Vec<_>>();
    assert_eq!(per_page(&cyrillic), per_page(&latin));
}

/// Text the bundled face can't draw all of keeps the Helvetica way: refused, naming the first
/// character neither face draws, or, for text PdfCraft generates, escaped as before. Text it draws
/// all of is set in it with nothing escaped, and Western European text stays in Helvetica.
#[test]
fn text_the_bundled_face_cannot_draw_is_refused_or_escaped_as_before() {
    let err = from_text("t", "Бележка\nПодпис: 签名", LETTER, 11.0).unwrap_err();
    let CreateError::Invalid(msg) = &err else { panic!("{err:?}") };
    assert!(msg.contains("(line 2)") && msg.contains("\"签\" (U+7B7E)"), "{msg}");
    let (doc, escaped) = from_text_escaped("r", "Бележка: 签名", LETTER, 11.0).unwrap();
    assert_eq!(escaped, 9, "every character Helvetica can't draw, as before");
    let shown = page_contents(&reopen(&doc)).join("\n");
    assert!(shown.contains(&format!("({ESCAPED_NOTE}) Tj")) && shown.contains("([U+0411][U+0435]"), "{shown}");
    let (doc, escaped) = from_text_escaped("Обобщение на коментарите", &format!("Коментар: {PANGRAM}\nPage 2"), LETTER, 11.0).unwrap();
    assert_eq!(escaped, 0);
    let doc = reopen(&doc);
    let shown = page_contents(&doc).join("\n");
    assert!(!shown.contains("[U+") && !shown.contains(ESCAPED_NOTE), "{shown}");
    assert_eq!(page_text(&doc, &pages(&doc)[0]), [format!("Коментар: {PANGRAM}"), "Page 2".to_string()]);
    // A soft hyphen, which Inter lacks, is drawn as the hyphen Helvetica draws for it.
    let doc = reopen(&from_text("t", "при\u{ad}мер", LETTER, 11.0).unwrap());
    assert_eq!(page_text(&doc, &pages(&doc)[0]), ["при-мер"]);
    // Western European text is still set in Helvetica, exactly as before.
    let doc = from_text("t", "Café 5€ ™", LETTER, 11.0).unwrap();
    let fonts: Vec<_> = doc.scan_objects().filter_map(|(_, o)| o.as_dict().and_then(|d| d.name(b"BaseFont").map(<[u8]>::to_vec))).collect();
    assert_eq!(fonts, [b"Helvetica".to_vec()]);
}

fn image_of(doc: &Document, page: usize) -> Dict {
    let p = &pages(doc)[page];
    let res = doc.resolve(p.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    match &*doc.resolve(xo.get(b"Im0").unwrap()) {
        Object::Stream(s) => s.dict.clone(),
        _ => panic!("not an image"),
    }
}

#[test]
fn bmp_gif_and_multi_page_tiff_images() {
    // BMP: 3×2 opaque colour.
    let bmp_img = craft_image_codecs::Image::from_u8(3, 2, craft_image_codecs::ChannelLayout::Rgb, [10, 20, 30].repeat(6)).unwrap();
    let bmp = craft_image_codecs::encode(&bmp_img, craft_image_codecs::Format::Bmp, &craft_image_codecs::EncodeOptions::default()).unwrap();
    // GIF: 2×2 with a transparent pixel.
    let gif_img = craft_image_codecs::Image::from_u8(
        2,
        2,
        craft_image_codecs::ChannelLayout::Rgba,
        vec![0, 0, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255],
    )
    .unwrap();
    let gif = craft_image_codecs::encode(&gif_img, craft_image_codecs::Format::Gif, &craft_image_codecs::EncodeOptions::default()).unwrap();
    // TIFF: two 8-bit gray pages, one at 144 dpi and one of only black and white.
    let tif = {
        let w = craft_tiff::TiffWriter::new(craft_tiff::ByteOrder::Little, false);
        let mut p1 = craft_tiff::IfdBuilder::new()
            .with(craft_tiff::tags::IMAGE_WIDTH, craft_tiff::Value::Long(vec![4]))
            .with(craft_tiff::tags::IMAGE_LENGTH, craft_tiff::Value::Long(vec![2]))
            .with(craft_tiff::tags::BITS_PER_SAMPLE, craft_tiff::Value::Short(vec![8]))
            .with(craft_tiff::tags::COMPRESSION, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::PHOTOMETRIC, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::SAMPLES_PER_PIXEL, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::RESOLUTION_UNIT, craft_tiff::Value::Short(vec![2]))
            .with(craft_tiff::tags::X_RESOLUTION, craft_tiff::Value::Rational(vec![(144, 1)]))
            .with(craft_tiff::tags::Y_RESOLUTION, craft_tiff::Value::Rational(vec![(144, 1)]));
        p1.set_image(craft_tiff::ImageData::Strips { rows_per_strip: 2, strips: vec![vec![128; 8]] });
        let mut p2 = craft_tiff::IfdBuilder::new()
            .with(craft_tiff::tags::IMAGE_WIDTH, craft_tiff::Value::Long(vec![2]))
            .with(craft_tiff::tags::IMAGE_LENGTH, craft_tiff::Value::Long(vec![2]))
            .with(craft_tiff::tags::BITS_PER_SAMPLE, craft_tiff::Value::Short(vec![8]))
            .with(craft_tiff::tags::COMPRESSION, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::PHOTOMETRIC, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::SAMPLES_PER_PIXEL, craft_tiff::Value::Short(vec![1]));
        p2.set_image(craft_tiff::ImageData::Strips { rows_per_strip: 2, strips: vec![vec![0, 255, 255, 0]] });
        w.write(&[p1, p2]).unwrap()
    };
    let doc = from_images(&[("a.bmp".into(), bmp), ("b.gif".into(), gif), ("scan.tif".into(), tif)]).unwrap();
    let doc = reopen(&doc);
    assert_eq!(pages(&doc).len(), 4, "one page per BMP and GIF, two for the TIFF");
    assert_eq!(media(&pages(&doc)[0]), [0.0, 0.0, 3.0, 2.0]);
    assert_eq!(image_of(&doc, 0).name(b"ColorSpace"), Some(&b"DeviceRGB"[..]));
    assert!(image_of(&doc, 1).contains(b"SMask"), "GIF transparency");
    assert_eq!(media(&pages(&doc)[2]), [0.0, 0.0, 2.0, 1.0], "4×2 px at 144 dpi");
    assert_eq!(image_of(&doc, 2).name(b"ColorSpace"), Some(&b"DeviceGray"[..]));
    assert!(matches!(from_images(&[("x.webp".into(), b"RIFF0000WEBP".to_vec())]), Err(CreateError::Image(..))));
}

/// #4937: a BMP whose header gives the pixel data's offset as 0 is placed as the same image as
/// the intact file, not shifted by the header bytes.
#[test]
fn a_bmp_with_a_zero_pixel_offset_is_placed_like_the_intact_file() {
    let pixels: Vec<u8> = (0..18).map(|i| i * 13).collect();
    let bmp_img = craft_image_codecs::Image::from_u8(3, 2, craft_image_codecs::ChannelLayout::Rgb, pixels).unwrap();
    let bmp = craft_image_codecs::encode(&bmp_img, craft_image_codecs::Format::Bmp, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let mut zero = bmp.clone();
    zero[10..14].copy_from_slice(&0u32.to_le_bytes());
    let samples = |data: Vec<u8>| {
        let doc = reopen(&from_images(&[("a.bmp".into(), data)]).unwrap());
        let res = doc.resolve(pages(&doc)[0].get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
        let Object::Stream(s) = &*doc.resolve(xo.get(b"Im0").unwrap()) else { panic!("not an image") };
        s.decoded().unwrap()
    };
    assert_eq!(samples(zero), samples(bmp));
}

/// #665 lifted the tiff crate's 256 MiB decode limit; a few bytes claiming a 60000x60000 page
/// (3.6 GB of gray pixels) must still be refused, not allocated.
#[test]
fn a_tiff_claiming_enormous_dimensions_is_refused() {
    let entries: [(u16, u16, u32); 9] = [
        (256, 4, 60_000), // ImageWidth
        (257, 4, 60_000), // ImageLength
        (258, 3, 8),      // BitsPerSample
        (259, 3, 1),      // Compression: none
        (262, 3, 1),      // BlackIsZero
        (273, 4, 122),    // StripOffsets: just past the IFD
        (277, 3, 1),      // SamplesPerPixel
        (278, 4, 60_000), // RowsPerStrip
        (279, 4, 1),      // StripByteCounts
    ];
    let mut tif = b"II*\0".to_vec();
    tif.extend_from_slice(&8u32.to_le_bytes());
    tif.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, kind, value) in entries {
        tif.extend_from_slice(&tag.to_le_bytes());
        tif.extend_from_slice(&kind.to_le_bytes());
        tif.extend_from_slice(&1u32.to_le_bytes());
        tif.extend_from_slice(&value.to_le_bytes());
    }
    tif.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(tif.len(), 122);
    tif.push(0);
    assert!(matches!(from_images(&[("huge.tif".into(), tif)]), Err(CreateError::Image(..))));
}

/// A PNG of a few bytes whose header claims `w`×`h` 8-bit RGBA pixels, with no pixel data.
fn png_claiming(w: u32, h: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in bytes {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let body = [kind, data].concat();
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let ihdr = [&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    chunk(b"IHDR", &ihdr);
    // An empty zlib stream: one stored block of no bytes.
    chunk(b"IDAT", &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01]);
    chunk(b"IEND", &[]);
    png
}

#[test]
fn a_tiny_png_claiming_huge_dimensions_is_refused_before_allocating() {
    // 68 bytes claiming 13 GiB (and 1 TiB) of pixels: refused before anything is allocated,
    // where it used to abort the process when the allocation failed.
    // The last claims 2^65 bytes, which wraps a plain product.
    for (w, h) in [(60_000, 60_000), (1 << 20, 1 << 18), (1 << 30, 1 << 30)] {
        let png = png_claiming(w, h);
        assert_eq!(png.len(), 68);
        let r = from_images(&[("huge.png".into(), png)]);
        assert!(matches!(&r, Err(CreateError::Image(_, m)) if m.contains("too large")), "{w}x{h}");
    }
}

#[test]
fn a_small_png_claiming_a_large_frame_is_refused_before_zero_filling() {
    // 100 MP RGBA = 400 MB is under the 2 GiB ceiling, but 68 bytes cannot hold it.
    let r = from_images(&[("big.png".into(), png_claiming(10_000, 10_000))]);
    assert!(matches!(&r, Err(CreateError::Image(_, m)) if m.contains("too large")));
}

/// Likewise a PNG: the png crate's limits don't cover the frame buffer, which its header sizes
fn png_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = png_crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// (60000x60000 RGBA is 14.4 GB). Refused before anything is allocated, not after.
#[test]
fn a_png_claiming_enormous_dimensions_is_refused() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&60_000u32.to_be_bytes());
    ihdr.extend_from_slice(&60_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    // A zlib stream holding one zero byte: far too little data, but a well-formed start.
    push_png_chunk(&mut png, *b"IDAT", &[0x78, 0x01, 0x01, 0x01, 0x00, 0xFE, 0xFF, 0x00, 0x00, 0x01, 0x00, 0x01]);
    push_png_chunk(&mut png, *b"IEND", &[]);
    match from_images(&[("huge.png".into(), png)]) {
        Err(CreateError::Image(_, m)) => assert!(m.contains("too large"), "{m}"),
        other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn images_export_as_jpeg_unchanged_and_others_as_png() {
    let doc = reopen(
        &from_images(&[("photo.png".into(), png_bytes(true)), ("scan.jpg".into(), jpeg_bytes()), ("flat.png".into(), png_bytes(false))]).unwrap(),
    );
    let out = extract_images(&doc, &[0, 1, 2], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    let kinds: Vec<(usize, &str, u32, u32)> = out.images.iter().map(|i| (i.page, i.extension, i.width, i.height)).collect();
    assert_eq!(kinds, [(0, "png", 4, 2), (1, "jpg", 3, 2), (2, "png", 4, 2)]);
    assert_eq!(out.images[1].data, jpeg_bytes(), "JPEG data is written as is");
    // The PNG round-trips the pixels, with the soft mask as alpha.
    let img = craft_image_codecs::decode_as_with(craft_image_codecs::Format::Png, &out.images[0].data, &craft_image_codecs::DecodeOptions::default())
        .unwrap();
    assert_eq!(img.layout(), craft_image_codecs::ChannelLayout::Rgba);
    let buf = img.as_u8().unwrap();
    assert_eq!(&buf[..8], &[200, 200, 200, 0, 200, 200, 200, 200]);
    // Pages filter; small images can be left out.
    assert_eq!(extract_images(&doc, &[2], 0).images.len(), 1);
    assert!(extract_images(&doc, &[0, 1, 2], 3).images.iter().all(|i| i.width.min(i.height) >= 3));
}

#[test]
fn indexed_and_one_bit_images_decode() {
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    // Replace the page's image with a 4×1 indexed image (two colours) and add a 1-bit mask.
    let page = pdfcraft_model::pages(&doc)[0].clone();
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    let (_, r) = xo.iter().next().map(|(k, v)| (k.clone(), v.as_ref().unwrap())).unwrap();
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"Width".to_vec(), Object::Int(4));
    d.set(b"Height".to_vec(), Object::Int(1));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(1));
    d.set(
        b"ColorSpace".to_vec(),
        Object::Array(vec![
            Object::name("Indexed"),
            Object::name("DeviceRGB"),
            Object::Int(1),
            Object::String(PdfString::literal(vec![255, 0, 0, 0, 0, 255])),
        ]),
    );
    doc.set(r, Object::Stream(Stream::from_raw(d, vec![0b0101_0000])));
    let out = extract_images(&doc, &[0], 0);
    let img = craft_image_codecs::decode_as_with(craft_image_codecs::Format::Png, &out.images[0].data, &craft_image_codecs::DecodeOptions::default())
        .unwrap();
    let buf = img.as_u8().unwrap();
    assert_eq!(&buf[..12], &[255, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 255]);
}

#[test]
fn jpeg_2000_images_are_embedded_as_is() {
    // A JP2 file: signature, ftyp, jp2h (ihdr 30 × 20, 3 components; resc 5906 px/m ≈ 150 dpi),
    // and a (stub) codestream.
    let bx = |ty: &[u8], payload: &[u8]| {
        let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(ty);
        v.extend_from_slice(payload);
        v
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&20u32.to_be_bytes());
    ihdr.extend_from_slice(&30u32.to_be_bytes());
    ihdr.extend_from_slice(&[0, 3, 7, 7, 0, 0]);
    let mut resc = Vec::new();
    for _ in 0..2 {
        resc.extend_from_slice(&5906u16.to_be_bytes());
        resc.extend_from_slice(&1u16.to_be_bytes());
    }
    resc.extend_from_slice(&[0, 0]);
    let jp2h = [bx(b"ihdr", &ihdr), bx(b"res ", &bx(b"resc", &resc))].concat();
    let file = [JP2_SIGNATURE.to_vec(), bx(b"ftyp", b"jp2 \0\0\0\0jp2 "), bx(b"jp2h", &jp2h), bx(b"jp2c", &[0xFF, 0x4F, 0xFF, 0x51])].concat();
    let doc = reopen(&from_images(&[("photo.jp2".into(), file.clone())]).unwrap());
    let p = &pages(&doc)[0];
    let m = media(p);
    assert!((m[2] - 30.0 * 72.0 / 150.0).abs() < 0.2 && (m[3] - 20.0 * 72.0 / 150.0).abs() < 0.2, "{m:?}");
    let out = extract_images(&doc, &[0], 0);
    assert!(out.images.is_empty() && out.skipped.len() == 1, "JPX can't be exported yet: {:?}", out.skipped);
    // A raw codestream: the size comes from SIZ.
    let mut siz = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
    for v in [64u32, 48, 0, 0] {
        siz.extend_from_slice(&v.to_be_bytes());
    }
    let doc = reopen(&from_images(&[("raw.j2k".into(), siz)]).unwrap());
    assert_eq!(media(&pages(&doc)[0])[2], 64.0);
}

#[test]
fn text_files_are_decoded_by_byte_order_mark_then_utf8_then_code_page() {
    let utf16 = |text: &str, big: bool| -> Vec<u8> {
        let mut v = if big { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
        for u in text.encode_utf16() {
            v.extend_from_slice(&if big { u.to_be_bytes() } else { u.to_le_bytes() });
        }
        v
    };
    assert_eq!(decode_text("Kış İstanbul".as_bytes()), "Kış İstanbul");
    assert_eq!(decode_text(b"\xEF\xBB\xBFMerhaba"), "Merhaba", "a UTF-8 byte order mark is dropped");
    assert_eq!(decode_text(&utf16("Kış İstanbul\r\nŞubat", false)), "Kış İstanbul\r\nŞubat");
    assert_eq!(decode_text(&utf16("Grüße 日本", true)), "Grüße 日本");
    // Not UTF-8: Windows-1254 for Turkish, 1252 for other Western text (Icelandic included).
    assert_eq!(decode_text(b"K\xFD\xFE \xDDstanbul \xF0\xFC\xE7"), "Kış İstanbul ğüç");
    assert_eq!(decode_text(b"\xDE\xF3r\xF0ur \xE1 \xEDslandi"), "Þórður á íslandi");
    assert_eq!(decode_text(b"caf\xE9 \x80 5"), "café € 5");
    // Odd and broken input never fails.
    assert_eq!(decode_text(&[0xFF, 0xFE, b'A']), "\u{FFFD}");
    assert_eq!(decode_text(b""), "");
}

#[test]
fn source_kind_tells_pdfs_images_and_text_apart() {
    assert_eq!(source_kind("a.bin", b"%PDF-1.7\n"), Some(SourceKind::Pdf));
    assert_eq!(source_kind("a.txt", b"junk before\n%PDF-1.4"), Some(SourceKind::Pdf), "a header after leading junk");
    assert_eq!(source_kind("a", &png_bytes(false)), Some(SourceKind::Image));
    assert_eq!(source_kind("a.txt", &jpeg_bytes()), Some(SourceKind::Image), "bytes win over the name");
    assert_eq!(source_kind("notes.TXT", b"hello"), Some(SourceKind::Text));
    assert_eq!(source_kind("notes.text", b""), Some(SourceKind::Text));
    // Text that merely starts like a BMP stays text; a truncated BMP header is not an image.
    assert_eq!(source_kind("b.txt", b"BMW drivers"), Some(SourceKind::Text));
    assert_eq!(source_kind("b.bmp", b"BM"), None);
    assert_eq!(source_kind("a.docx", b"PK\x03\x04"), Some(SourceKind::Office), "Office documents convert through LibreOffice");
    assert_eq!(source_kind("", b""), None);
    // Only the GIF versions Create decodes count as images, so detection never promises a
    // conversion that then fails.
    assert_eq!(source_kind("a.gif", b"GIF8x not a gif"), None);
    assert_eq!(source_kind("notes.txt", b"GIF8 is a word here"), Some(SourceKind::Text));
}

/// BigTIFF (version 43, used for large scans) is detected and converted like a classic TIFF.
#[test]
fn bigtiff_images_become_pages() {
    let mut img = craft_image_codecs::Image::from_u8(4, 2, craft_image_codecs::ChannelLayout::Gray, vec![128; 8]).unwrap();
    img.meta.dpi = Some((144.0, 144.0));
    let opts = craft_image_codecs::EncodeOptions { tiff_bigtiff: true, ..Default::default() };
    let tif = craft_image_codecs::encode(&img, craft_image_codecs::Format::Tiff, &opts).unwrap();
    assert!(tif.starts_with(b"II+\0"), "the encoder wrote a BigTIFF");
    assert_eq!(source_kind("scan.tif", &tif), Some(SourceKind::Image));
    let doc = reopen(&from_images(&[("scan.tif".into(), tif)]).unwrap());
    assert_eq!(pages(&doc).len(), 1);
    assert_eq!(media(&pages(&doc)[0]), [0.0, 0.0, 2.0, 1.0], "4×2 px at 144 dpi");
}

/// A PCX header for a `w` by `h` image at 72 dpi.
fn pcx_header(version: u8, bits: u8, planes: u8, stride: u16, w: u16, h: u16) -> Vec<u8> {
    let mut pcx = vec![0u8; 128];
    pcx[..4].copy_from_slice(&[0x0A, version, 1, bits]);
    pcx[8..10].copy_from_slice(&(w - 1).to_le_bytes());
    pcx[10..12].copy_from_slice(&(h - 1).to_le_bytes());
    pcx[12..14].copy_from_slice(&72u16.to_le_bytes());
    pcx[14..16].copy_from_slice(&72u16.to_le_bytes());
    pcx[65] = planes;
    pcx[66..68].copy_from_slice(&stride.to_le_bytes());
    pcx
}

/// A 24-bit PCX: each scanline holds a red, a green and a blue row.
#[test]
fn pcx_images_become_pages() {
    let mut pcx = pcx_header(5, 8, 3, 2, 2, 2);
    pcx.extend_from_slice(&[10, 11, 20, 21, 30, 31]);
    pcx.extend_from_slice(&[40, 41, 50, 51, 60, 61]);
    let embedded = super::pcx("a.pcx", &pcx).unwrap();
    assert_eq!(embedded.data, [10, 20, 30, 11, 21, 31, 40, 50, 60, 41, 51, 61]);
    let doc = reopen(&from_images(&[("a.pcx".into(), pcx)]).unwrap());
    assert_eq!(pages(&doc).len(), 1);
    assert_eq!(media(&pages(&doc)[0]), [0.0, 0.0, 2.0, 2.0]);
    assert_eq!(image_of(&doc, 0).name(b"ColorSpace"), Some(&b"DeviceRGB"[..]));
}

#[test]
fn a_pcx_run_may_cross_planes_but_not_scanlines() {
    // 0xC4 repeats 7 four times: the red row and half of the green one
    let mut pcx = pcx_header(5, 8, 3, 2, 2, 1);
    pcx.extend_from_slice(&[0xC4, 7, 8, 9]);
    assert_eq!(super::pcx("a.pcx", &pcx).unwrap().data[..], [7, 7, 8, 7, 7, 9]);
    let mut pcx = pcx_header(5, 8, 3, 2, 2, 2);
    pcx.extend_from_slice(&[0xC8, 7, 1, 2, 3, 4]);
    assert!(super::pcx("a.pcx", &pcx).is_err(), "eight bytes in a six-byte scanline");
}

#[test]
fn an_8_bit_pcx_uses_its_palette_and_is_grey_without_one() {
    let mut pcx = pcx_header(5, 8, 1, 2, 2, 1);
    pcx.extend_from_slice(&[1, 2]);
    assert_eq!(super::pcx("a.pcx", &pcx).unwrap().data[..], [1, 1, 1, 2, 2, 2], "no palette: grey");
    pcx.push(0x0C);
    let mut palette = vec![0u8; 768];
    palette[3..9].copy_from_slice(&[9, 8, 7, 6, 5, 4]);
    pcx.extend_from_slice(&palette);
    assert_eq!(super::pcx("a.pcx", &pcx).unwrap().data[..], [9, 8, 7, 6, 5, 4]);
}

#[test]
fn bit_plane_pcx_images_read_their_palette() {
    // version 2, one plane: black and white
    let mut pcx = pcx_header(2, 1, 1, 2, 2, 1);
    pcx.extend_from_slice(&[0b1000_0000, 0]);
    assert!(from_images(&[("a.pcx".into(), pcx.clone())]).is_ok(), "an old version is still a PCX");
    assert_eq!(super::pcx("a.pcx", &pcx).unwrap().data[..], [255, 255, 255, 0, 0, 0]);
    // two planes: colour 3 is at byte 16 + 9
    let mut pcx = pcx_header(5, 1, 2, 1, 1, 1);
    pcx[25..28].copy_from_slice(&[1, 2, 3]);
    pcx.extend_from_slice(&[0x80, 0x80]);
    assert_eq!(super::pcx("a.pcx", &pcx).unwrap().data[..], [1, 2, 3]);
}

#[test]
fn damaged_pcx_headers_and_bodies_are_refused() {
    let no_planes = pcx_header(5, 8, 0, 2, 2, 1);
    let no_stride = pcx_header(5, 8, 3, 0, 2, 1);
    let short_stride = pcx_header(5, 8, 3, 1, 2, 1);
    let short_body = pcx_header(5, 8, 3, 2, 2, 1);
    for bytes in [no_planes, no_stride, short_stride, short_body] {
        assert!(super::pcx("a.pcx", &bytes).is_err());
    }
    assert!(super::pcx("a.pcx", &[0x0A, 5, 1, 8]).is_err(), "no header");
}

/// A synthetic ICC profile: a 128-byte header (size, device class, colour space, `acsp`) and
/// some payload. Only the header is read.
fn icc_profile(space: &[u8; 4]) -> Vec<u8> {
    let mut p = vec![0u8; 300];
    p[..4].copy_from_slice(&300u32.to_be_bytes());
    p[12..16].copy_from_slice(b"prtr");
    p[16..20].copy_from_slice(space);
    p[36..40].copy_from_slice(b"acsp");
    for (i, b) in p.iter_mut().enumerate().skip(128) {
        *b = i as u8;
    }
    p
}

/// A minimal CMYK JPEG header (SOI, Adobe APP14, `profile` in two APP2 ICC_PROFILE chunks,
/// SOF0 3×2 with four components, EOI).
fn cmyk_jpeg_bytes(profile: &[u8]) -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8];
    v.extend_from_slice(&[0xFF, 0xEE, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, 2]);
    let (a, b) = profile.split_at(profile.len() / 2);
    // Written out of order: the sequence numbers decide.
    for (seq, part) in [(2u8, b), (1, a)] {
        v.extend_from_slice(&[0xFF, 0xE2]);
        v.extend_from_slice(&(2 + 14 + part.len() as u16).to_be_bytes());
        v.extend_from_slice(b"ICC_PROFILE\0");
        v.extend_from_slice(&[seq, 2]);
        v.extend_from_slice(part);
    }
    v.extend_from_slice(&[0xFF, 0xC0, 0, 20, 8, 0, 2, 0, 3, 4, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 4, 0x11, 0]);
    v.extend_from_slice(&[0xFF, 0xD9]);
    v
}

/// The ICC profile behind an image's colour space: (`/N`, `/Alternate`, profile bytes, object).
fn icc_of(doc: &Document, image: &Dict) -> Option<(i64, Vec<u8>, Vec<u8>, Object)> {
    let cs = image.get(b"ColorSpace")?.as_array()?.clone();
    assert_eq!(cs.first().and_then(Object::as_name), Some(&b"ICCBased"[..]));
    let r = cs.get(1)?.clone();
    let Object::Stream(s) = &*doc.resolve(&r) else { panic!("the ICC profile is not a stream") };
    Some((s.dict.int(b"N")?, s.dict.name(b"Alternate")?.to_vec(), s.decoded().unwrap(), r))
}

/// Move the synthetic fixture's frame before its application segments.
fn jpeg_frame_first(mut bytes: Vec<u8>) -> Vec<u8> {
    let at = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    let len = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
    let frame: Vec<_> = bytes.drain(at..at + 2 + len).collect();
    bytes.splice(2..2, frame);
    bytes
}

#[test]
fn jpeg_fill_bytes_and_metadata_after_frame_are_preserved() {
    let profile = icc_profile(b"CMYK");
    let mut bytes = jpeg_frame_first(cmyk_jpeg_bytes(&profile));
    // Fill before SOF and APP14, including multiple consecutive fill bytes.
    bytes.splice(24..24, [0xFF, 0xFF]);
    bytes.insert(2, 0xFF);
    let doc = reopen(&from_images(&[("filled.jpg".into(), bytes.clone())]).unwrap());
    let image = image_of(&doc, 0);
    let (n, alt, data, _) = icc_of(&doc, &image).unwrap();
    assert_eq!((n, alt.as_slice(), data), (4, &b"DeviceCMYK"[..], profile));
    assert!(image.contains(b"Decode"), "APP14 after SOF still inverts CMYK");
    assert_eq!(extract_images(&doc, &[0], 0).images[0].data, bytes);

    let embedded = jpeg("density.jpg", &jpeg_frame_first(jpeg_bytes())).unwrap();
    assert_eq!(embedded.px, (3, 2));
    assert_eq!(embedded.dpi, (300.0, 300.0), "JFIF after SOF is read");

    // A mismatched profile found after SOF still falls back leniently, as in #729.
    let bytes = jpeg_frame_first(cmyk_jpeg_bytes(&icc_profile(b"RGB ")));
    let doc = reopen(&from_images(&[("mismatch.jpg".into(), bytes)]).unwrap());
    assert_eq!(image_of(&doc, 0).name(b"ColorSpace"), Some(&b"DeviceCMYK"[..]));
}

#[test]
fn jpeg_segment_scan_stops_at_sos_or_eoi() {
    let profile = icc_profile(b"CMYK");
    for marker in [0xDA, 0xD9] {
        let mut bytes = jpeg_frame_first(cmyk_jpeg_bytes(&profile));
        bytes.truncate(bytes.len() - 2);
        // Neither marker needs a segment length to stop metadata scanning. The trailing
        // invalid APP2 would fail if entropy data or bytes after EOI were walked.
        bytes.extend_from_slice(&[0xFF, 0xFF, marker, 0xFF, 0xE2, 0, 1]);
        let embedded = jpeg("boundary.jpg", &bytes).unwrap();
        assert_eq!(embedded.icc, Some(profile.clone()));
        assert_eq!(embedded.px, (3, 2));
    }
}

#[test]
fn jpeg_segment_scan_rejects_truncated_or_invalid_lengths() {
    for tail in [&[0xFF][..], &[0xFF, 0xFF], &[0xFF, 0xE2], &[0xFF, 0xE2, 0], &[0xFF, 0xE2, 0, 0], &[0xFF, 0xE2, 0, 1], &[0xFF, 0xE2, 0, 3]] {
        let mut bytes = jpeg_bytes();
        bytes.truncate(bytes.len() - 2);
        bytes.extend_from_slice(tail);
        assert!(jpeg("truncated.jpg", &bytes).is_err(), "tail: {tail:?}");
    }
}

#[test]
fn embedded_icc_profiles_tag_the_image_colour_space() {
    // A CMYK JPEG keeps its profile as /ICCBased (N 4), its data byte for byte and its Decode.
    let cmyk = icc_profile(b"CMYK");
    let jpeg = cmyk_jpeg_bytes(&cmyk);
    let rgb = icc_profile(b"RGB ");
    let png = {
        let mut img = craft_image_codecs::Image::from_u8(2, 1, craft_image_codecs::ChannelLayout::Rgb, vec![10, 20, 30, 40, 50, 60]).unwrap();
        img.icc = Some(rgb.clone());
        craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
    };
    let doc = reopen(&from_images(&[("a.jpg".into(), jpeg.clone()), ("b.jpg".into(), jpeg.clone()), ("c.png".into(), png)]).unwrap());
    let (n, alt, data, first) = icc_of(&doc, &image_of(&doc, 0)).expect("the CMYK JPEG is ICC-tagged");
    assert_eq!((n, alt.as_slice(), data), (4, &b"DeviceCMYK"[..], cmyk.clone()));
    assert!(image_of(&doc, 0).contains(b"Decode"), "Adobe CMYK stays inverted");
    let p = &pages(&doc)[0];
    let res = doc.resolve(p.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    let Object::Stream(s) = &*doc.resolve(xo.get(b"Im0").unwrap()) else { panic!() };
    assert_eq!(*s.raw, jpeg, "the JPEG data is embedded as is");
    let (_, _, _, second) = icc_of(&doc, &image_of(&doc, 1)).unwrap();
    assert_eq!(first, second, "images with the same profile share one profile object");
    // A PNG iCCP profile tags an RGB image (N 3).
    let (n, alt, data, _) = icc_of(&doc, &image_of(&doc, 2)).expect("the PNG is ICC-tagged");
    assert_eq!((n, alt.as_slice(), data), (3, &b"DeviceRGB"[..], rgb.clone()));
    // The colour space is still exported as CMYK / RGB.
    let out = extract_images(&doc, &[0, 1, 2], 0);
    assert_eq!(out.images.len(), 3, "{:?}", out.skipped);

    // A profile for another colour space, a damaged one or a missing chunk: the device space.
    let mut no_acsp = cmyk.clone();
    no_acsp[36] = b'x';
    let missing_chunk = {
        let mut v = cmyk_jpeg_bytes(&cmyk);
        // Drop the first APP2 segment (sequence 2 of 2).
        let at = v.windows(2).position(|w| w == [0xFF, 0xE2]).unwrap();
        let len = u16::from_be_bytes([v[at + 2], v[at + 3]]) as usize;
        v.drain(at..at + 2 + len);
        v
    };
    for (what, bytes) in [("an RGB profile", cmyk_jpeg_bytes(&rgb)), ("no acsp", cmyk_jpeg_bytes(&no_acsp)), ("a missing chunk", missing_chunk)] {
        let doc = reopen(&from_images(&[("x.jpg".into(), bytes)]).unwrap());
        assert_eq!(image_of(&doc, 0).name(b"ColorSpace"), Some(&b"DeviceCMYK"[..]), "{what}");
    }

    // image_xobject (stamps, signatures, inserted images) tags its image the same way.
    let mut doc = Document::new_empty();
    let (r, _) = image_xobject(&mut doc, "a.jpg", &jpeg).unwrap();
    let Object::Stream(s) = &*doc.get(r) else { panic!() };
    assert_eq!(icc_of(&doc, &s.dict).map(|(n, ..)| n), Some(4));
}

/// Replaces page 0's image with the stream `image` builds (it can add objects, e.g. a mask).
fn with_image(doc: &mut Document, image: impl FnOnce(&mut Document) -> Stream) {
    let page = pdfcraft_model::pages(doc)[0].clone();
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    let r = xo.iter().next().map(|(_, v)| v.as_ref().unwrap()).unwrap();
    let s = image(doc);
    doc.set(r, Object::Stream(s));
}

fn image_dict(w: i64, h: i64, space: &str, bpc: i64) -> Dict {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"Width".to_vec(), Object::Int(w));
    d.set(b"Height".to_vec(), Object::Int(h));
    d.set(b"ColorSpace".to_vec(), Object::name(space));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(bpc));
    d
}

/// The exported file's extension and its pixels as RGBA.
fn exported_rgba(doc: &Document) -> (&'static str, Vec<u8>) {
    let out = extract_images(doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    let img = &out.images[0];
    let ext = if img.extension == "jpg" { "jpg" } else { "png" };
    let decoded = craft_image_codecs::decode(&img.data).unwrap().to_rgba8();
    (ext, decoded)
}

fn alphas(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>().0.iter().map(|p| p[3]).collect()
}

/// A 4×2 grey JPEG (mid grey).
fn real_jpeg() -> Vec<u8> {
    let img = craft_image_codecs::Image::from_u8(4, 2, craft_image_codecs::ChannelLayout::Gray, vec![128u8; 8]).unwrap();
    let opts = craft_image_codecs::EncodeOptions { jpeg_quality: 95, ..Default::default() };
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &opts).unwrap()
}

#[test]
fn jpeg_images_with_a_soft_mask_export_as_png_with_alpha() {
    // Issue #645: a cut-out photo (JPEG with an /SMask) lost its transparent background.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mask = Stream::from_raw(image_dict(4, 2, "DeviceGray", 8), vec![0, 255, 0, 255, 255, 0, 255, 0]);
        let m = doc.add(Object::Stream(mask));
        let mut d = image_dict(4, 2, "DeviceGray", 8);
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        d.set(b"SMask".to_vec(), Object::Ref(m));
        Stream::from_raw(d, real_jpeg())
    });
    let (ext, rgba) = exported_rgba(&doc);
    assert_eq!(ext, "png", "a JPEG with transparency is written as a PNG");
    assert_eq!(alphas(&rgba), [0, 255, 0, 255, 255, 0, 255, 0]);
    assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[0].abs_diff(128) <= 4 && p[0] == p[1] && p[1] == p[2]), "{rgba:?}");
    // Without a mask the JPEG is still written as is.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |_| {
        let mut d = image_dict(4, 2, "DeviceGray", 8);
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        Stream::from_raw(d, real_jpeg())
    });
    let out = extract_images(&doc, &[0], 0);
    assert_eq!((out.images[0].extension, &out.images[0].data), ("jpg", &real_jpeg()));
}

#[test]
/// Both image export paths apply mask intervals independently of the image's component Decode.
fn soft_mask_decode_ranges_become_exported_alpha() {
    for indirect in [false, true] {
        for (range, expected) in [
            ([0.25, 0.75], [64, 128, 191]),
            ([0.75, 0.25], [191, 127, 64]),
            ([1.0, 0.0], [255, 127, 0]),
            ([-1.0, 2.0], [0, 129, 255]),
            ([0.5, 0.5], [128, 128, 128]),
        ] {
            let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
            with_image(&mut doc, |doc| {
                let endpoints = range.into_iter().map(|v| {
                    let value = Object::Real(v);
                    if indirect { Object::Ref(doc.add(value)) } else { value }
                });
                let decode = Object::Array(endpoints.collect());
                let decode = if indirect { Object::Ref(doc.add(decode)) } else { decode };
                let mut mask = image_dict(3, 1, "DeviceGray", 8);
                mask.set(b"Decode".to_vec(), decode);
                let mask = doc.add(Object::Stream(Stream::from_raw(mask, vec![0, 128, 255])));
                let mut image = image_dict(3, 1, "DeviceRGB", 8);
                image.set(b"SMask".to_vec(), Object::Ref(mask));
                image.set(b"Decode".to_vec(), decode_array(&[1.0, 0.0, 0.0, 1.0, 0.0, 1.0]));
                Stream::from_raw(image, [0, 64, 255].repeat(3))
            });
            let doc = reopen(&doc);
            let out = extract_images(&doc, &[0], 0);
            assert!(out.skipped.is_empty(), "{:?}", out.skipped);
            assert_eq!(out.images.len(), 1);
            let pixels = exported_png_pixels(&out.images[0].data);
            assert_eq!(alphas(&pixels), expected, "Decode {range:?}, indirect={indirect}");
            assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[..3] == [255, 64, 255]), "image component Decode stays independent");
            let (ext, bytes) = image_file(&doc, out.images[0].object).unwrap();
            assert_eq!(ext, "png");
            assert_eq!(exported_png_pixels(&bytes), pixels, "Save Image As and Export all images agree");
        }
    }
}

#[test]
/// Packed and JPEG samples map to opacity before resizing to their image's dimensions.
fn soft_mask_decode_maps_packed_and_jpeg_masks_before_resizing() {
    for jpeg in [false, true] {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mask = if jpeg {
                let mut mask = image_dict(4, 2, "DeviceGray", 8);
                mask.set(b"Filter".to_vec(), Object::name("DCTDecode"));
                mask.set(b"Decode".to_vec(), decode_array(&[0.25, 0.25]));
                Stream::from_raw(mask, real_jpeg())
            } else {
                let mut mask = image_dict(2, 1, "DeviceGray", 1);
                mask.set(b"Decode".to_vec(), decode_array(&[-1.0, 2.0]));
                Stream::from_raw(mask, vec![0b0100_0000])
            };
            let mask = doc.add(Object::Stream(mask));
            let mut image = image_dict(4, 2, "DeviceRGB", 8);
            image.set(b"SMask".to_vec(), Object::Ref(mask));
            Stream::from_raw(image, vec![10; 24])
        });
        // Clipping before resizing differs from resizing first, then clipping to [0, 255].
        let expected = if jpeg { vec![64; 8] } else { vec![0, 64, 191, 255, 0, 64, 191, 255] };
        assert_eq!(alphas(&exported_rgba(&reopen(&doc)).1), expected, "jpeg={jpeg}");
    }
}

#[test]
fn masks_reached_through_a_second_reference_still_become_alpha() {
    // /SMask and /Mask pointing at an object that is itself only a reference to the mask stream.
    let soft =
        |doc: &mut Document| doc.add(Object::Stream(Stream::from_raw(image_dict(4, 2, "DeviceGray", 8), vec![0, 200, 200, 200, 200, 200, 200, 0])));
    let stencil = |doc: &mut Document| {
        let mut md = Dict::new();
        md.set(b"Type".to_vec(), Object::name("XObject"));
        md.set(b"Subtype".to_vec(), Object::name("Image"));
        md.set(b"Width".to_vec(), Object::Int(4));
        md.set(b"Height".to_vec(), Object::Int(2));
        md.set(b"ImageMask".to_vec(), Object::Bool(true));
        doc.add(Object::Stream(Stream::from_raw(md, vec![0b1100_0000, 0b0011_0000])))
    };
    for (key, mask, expected) in [
        ("SMask", soft as fn(&mut Document) -> ObjRef, [0, 200, 200, 200, 200, 200, 200, 0]),
        ("Mask", stencil as fn(&mut Document) -> ObjRef, [0, 0, 255, 255, 255, 255, 0, 0]),
    ] {
        let mut exported = Vec::new();
        for hops in [1, 2] {
            let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
            with_image(&mut doc, |doc| {
                let mut r = mask(doc);
                for _ in 1..hops {
                    r = doc.add(Object::Ref(r));
                }
                let mut d = image_dict(4, 2, "DeviceRGB", 8);
                d.set(key.as_bytes().to_vec(), Object::Ref(r));
                Stream::from_raw(d, vec![10; 24])
            });
            exported.push(alphas(&exported_rgba(&doc).1));
        }
        assert_eq!(exported[0], expected, "{key}, one reference");
        assert_eq!(exported[1], expected, "{key}, two references");
    }
}

#[test]
fn soft_masks_of_another_size_and_stencil_and_colour_key_masks_become_alpha() {
    // A 2×1 soft mask on a 4×2 image is scaled to the image's size.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let m = doc.add(Object::Stream(Stream::from_raw(image_dict(2, 1, "DeviceGray", 8), vec![0, 255])));
        let mut d = image_dict(4, 2, "DeviceRGB", 8);
        d.set(b"SMask".to_vec(), Object::Ref(m));
        Stream::from_raw(d, vec![10; 24])
    });
    let a = alphas(&exported_rgba(&doc).1);
    assert!(a[0] < 64 && a[3] > 192 && a[4] < 64 && a[7] > 192, "{a:?}");

    // A stencil /Mask: its 1 samples hide the image.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mut md = Dict::new();
        md.set(b"Type".to_vec(), Object::name("XObject"));
        md.set(b"Subtype".to_vec(), Object::name("Image"));
        md.set(b"Width".to_vec(), Object::Int(4));
        md.set(b"Height".to_vec(), Object::Int(2));
        md.set(b"ImageMask".to_vec(), Object::Bool(true));
        let m = doc.add(Object::Stream(Stream::from_raw(md, vec![0b1100_0000, 0b0011_0000])));
        let mut d = image_dict(4, 2, "DeviceRGB", 8);
        d.set(b"Mask".to_vec(), Object::Ref(m));
        Stream::from_raw(d, vec![10; 24])
    });
    assert_eq!(alphas(&exported_rgba(&doc).1), [0, 0, 255, 255, 255, 255, 0, 0]);

    // A colour-key /Mask: pure white pixels are transparent.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |_| {
        let mut d = image_dict(2, 1, "DeviceRGB", 8);
        d.set(b"Mask".to_vec(), Object::Array([250, 255, 250, 255, 250, 255].map(Object::Int).to_vec()));
        Stream::from_raw(d, vec![255, 255, 255, 255, 0, 0])
    });
    assert_eq!(exported_rgba(&doc).1, [255, 255, 255, 0, 255, 0, 0, 255]);

    // A soft mask with /Matte: the colours are un-blended from the matte colour.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mut md = image_dict(2, 1, "DeviceGray", 8);
        md.set(b"Matte".to_vec(), Object::Array(vec![Object::Int(1)]));
        let m = doc.add(Object::Stream(Stream::from_raw(md, vec![255, 128])));
        let mut d = image_dict(2, 1, "DeviceGray", 8);
        d.set(b"SMask".to_vec(), Object::Ref(m));
        // Black at half alpha, pre-blended with white: 255 + (0 − 255) × 128 / 255 ≈ 127.
        Stream::from_raw(d, vec![0, 127])
    });
    let rgba = exported_rgba(&doc).1;
    assert_eq!(rgba[..4], [0, 0, 0, 255]);
    assert!(rgba[4] <= 2 && rgba[7] == 128, "{rgba:?}");
}

#[test]
fn damaged_masks_and_sizes_never_panic() {
    for (w, h, mw, mh, data) in [(4, 2, -3, 1, vec![]), (4, 2, i64::MAX, 2, vec![0; 8]), (-4, 2, 4, 2, vec![0; 8]), (4, 2, 4, 2, vec![])] {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let m = doc.add(Object::Stream(Stream::from_raw(image_dict(mw, mh, "DeviceGray", 8), data.clone())));
            let mut d = image_dict(w, h, "DeviceRGB", 8);
            d.set(b"SMask".to_vec(), Object::Ref(m));
            d.set(b"Mask".to_vec(), Object::Array(vec![Object::Real(f64::NAN), Object::Int(-5)]));
            Stream::from_raw(d, vec![10; 24])
        });
        let page = pdfcraft_model::pages(&doc)[0].clone();
        let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
        let r = xo.iter().next().map(|(_, v)| v.as_ref().unwrap()).unwrap();
        let _ = extract_images(&doc, &[0], 0);
        let _ = image_file(&doc, r);
    }
}

#[test]
fn a_jpeg_with_thousands_of_extended_xmp_chunks_keeps_its_mask() {
    // Export decodes a JPEG with a soft mask, or a JPEG soft mask, to make a PNG with alpha. A JPEG
    // whose Extended XMP chunks would take the decoder quadratic time is decoded without them,
    // which is linear in what is left, so the mask survives; a JPEG mask past the same bound is
    // still left out, without reaching the decoder.
    let flood = crate::upright_image::tests::with_extended_xmp_chunks(&real_jpeg(), 5_000);
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mask = doc.add(Object::Stream(Stream::from_raw(image_dict(4, 2, "DeviceGray", 8), vec![0; 8])));
        let mut d = image_dict(4, 2, "DeviceGray", 8);
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        d.set(b"SMask".to_vec(), Object::Ref(mask));
        Stream::from_raw(d, flood.clone())
    });
    crate::extract::JPEGS_DECODED.with(|n| n.set(0));
    let out = extract_images(&doc, &[0], 0);
    assert_eq!(out.images[0].extension, "png");
    assert_eq!(crate::extract::JPEGS_DECODED.with(std::cell::Cell::get), 1);
    // The chunks themselves are gone, so the decoder never saw them.
    assert!(!out.images[0].data.windows(5).any(|w| w == b"http:"));

    crate::extract::JPEGS_DECODED.with(|n| n.set(0));

    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mut md = image_dict(4, 2, "DeviceGray", 8);
        md.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let mask = doc.add(Object::Stream(Stream::from_raw(md, flood.clone())));
        let mut d = image_dict(4, 2, "DeviceRGB", 8);
        d.set(b"SMask".to_vec(), Object::Ref(mask));
        Stream::from_raw(d, vec![10; 24])
    });
    assert_eq!(alphas(&exported_rgba(&doc).1), [255; 8]);
    assert_eq!(crate::extract::JPEGS_DECODED.with(std::cell::Cell::get), 0);
}

#[test]
fn indexed_image_export_clamps_samples_to_hival() {
    for palette in [vec![255, 0, 0, 0, 0, 255], vec![255, 0, 0, 0, 0, 255, 0, 255, 0, 255, 255, 255]] {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        let page = pdfcraft_model::pages(&doc)[0].clone();
        let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
        let image = xo.iter().next().unwrap().1.as_ref().unwrap();
        let mut dict = Dict::new();
        dict.set(b"Type".to_vec(), Object::name("XObject"));
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(4));
        dict.set(b"Height".to_vec(), Object::Int(1));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(2));
        dict.set(
            b"ColorSpace".to_vec(),
            Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), Object::Int(1), Object::String(PdfString::literal(palette))]),
        );
        // Default Decode preserves sample values0,1,2,3. Values2 and3 clamp to hival1.
        doc.set(image, Object::Stream(Stream::from_raw(dict, vec![0b0001_1011])));
        let out = extract_images(&doc, &[0], 0);
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        assert_eq!(out.images.len(), 1);
        assert_eq!(exported_png_pixels(&out.images[0].data), vec![255, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255]);
    }
}

fn exported_png_pixels(bytes: &[u8]) -> Vec<u8> {
    let img = craft_image_codecs::decode_as_with(craft_image_codecs::Format::Png, bytes, &craft_image_codecs::DecodeOptions::default()).unwrap();
    img.as_u8().unwrap().to_vec()
}

fn indexed_export_fixture(
    hival: Object,
    palette: Vec<u8>,
    stream_table: bool,
    indirect_hival: bool,
    bpc: i64,
    samples: Vec<u8>,
) -> (Document, pdfcraft_cos::ObjRef) {
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].clone();
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    let image = xo.iter().next().unwrap().1.as_ref().unwrap();
    let table = if stream_table {
        Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), &palette))))
    } else {
        Object::String(PdfString::literal(palette))
    };
    let hival = if indirect_hival { Object::Ref(doc.add(hival)) } else { hival };
    let mut dict = Dict::new();
    dict.set(b"Type".to_vec(), Object::name("XObject"));
    dict.set(b"Subtype".to_vec(), Object::name("Image"));
    dict.set(b"Width".to_vec(), Object::Int(4));
    dict.set(b"Height".to_vec(), Object::Int(1));
    dict.set(b"BitsPerComponent".to_vec(), Object::Int(bpc));
    dict.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), hival, table]));
    doc.set(image, Object::Stream(Stream::from_raw(dict, samples)));
    (doc, image)
}

#[test]
fn indexed_hival_resolves_indirect_values_and_stream_palettes() {
    for (bpc, samples) in [(2, vec![0x1b]), (4, vec![0x01, 0x23]), (8, vec![0, 1, 2, 255])] {
        let (doc, image) = indexed_export_fixture(Object::Int(1), vec![255, 0, 0, 0, 0, 255], true, true, bpc, samples);
        let (ext, bytes) = crate::extract::image_file(&doc, image).unwrap();
        assert_eq!(ext, "png");
        assert_eq!(exported_png_pixels(&bytes), vec![255, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255]);
    }
}

#[test]
fn indexed_lookup_stream_has_a_size_cap() {
    // A lookup table needs 256 × 4 bytes at most; a 1 MiB one is refused, not decoded whole.
    let mut palette = vec![255, 0, 0, 0, 0, 255];
    palette.resize(1 << 20, 0);
    let (doc, image) = indexed_export_fixture(Object::Int(1), palette, true, false, 8, vec![0, 1, 0, 1]);
    assert!(crate::extract::image_file(&doc, image).unwrap_err().contains("lookup table"));
}

#[test]
fn indexed_hival_boundary_values_keep_valid_palette_entries() {
    let palette: Vec<u8> = (0..=255u8).flat_map(|i| [i, 255 - i, 17]).collect();
    for high in [0, 255] {
        let (doc, image) = indexed_export_fixture(Object::Int(high), palette.clone(), false, false, 8, vec![0, 1, 254, 255]);
        let (_, bytes) = crate::extract::image_file(&doc, image).unwrap();
        let expected: Vec<u8> = [0u8, 1, 254, 255]
            .into_iter()
            .flat_map(|i| {
                let i = i.min(high as u8);
                [i, 255 - i, 17]
            })
            .collect();
        assert_eq!(exported_png_pixels(&bytes), expected);
    }
}

#[test]
fn indexed_hival_rejects_invalid_values_without_panicking() {
    for high in [Object::Int(-1), Object::Int(256), Object::Real(1.0), Object::Null, Object::name("bad")] {
        let (doc, image) = indexed_export_fixture(high, vec![255, 0, 0], false, false, 8, vec![0; 4]);
        assert!(crate::extract::image_file(&doc, image).unwrap_err().contains("invalid hival"));
        let out = extract_images(&doc, &[0], 0);
        assert!(out.images.is_empty());
        assert_eq!(out.skipped.len(), 1);
        assert!(out.skipped[0].2.contains("invalid hival"));
    }
}

#[test]
fn indexed_hival_clamping_preserves_raw_colour_key_mask_samples() {
    let (mut doc, image) = indexed_export_fixture(Object::Int(1), vec![255, 0, 0, 0, 0, 255], false, false, 2, vec![0x1b]);
    let Object::Stream(mut stream) = (*doc.get(image)).clone() else { panic!("image stream") };
    stream.dict.set(b"Mask".to_vec(), Object::Array(vec![Object::Int(2), Object::Int(2)]));
    doc.set(image, Object::Stream(stream));
    let (_, bytes) = crate::extract::image_file(&doc, image).unwrap();
    assert_eq!(exported_png_pixels(&bytes), vec![255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 0, 255, 255]);
}

#[test]
fn indexed_hival_missing_element_returns_export_error() {
    let (mut doc, image) = indexed_export_fixture(Object::Int(1), vec![255, 0, 0], false, false, 8, vec![0; 4]);
    let Object::Stream(mut stream) = (*doc.get(image)).clone() else { panic!("image stream") };
    stream.dict.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB")]));
    doc.set(image, Object::Stream(stream));
    assert!(crate::extract::image_file(&doc, image).unwrap_err().contains("invalid hival"));
}

#[test]
fn indexed_hival_keeps_existing_short_palette_fallback() {
    let (doc, image) = indexed_export_fixture(Object::Int(1), vec![255, 0, 0], false, false, 2, vec![0x1b]);
    let (_, bytes) = crate::extract::image_file(&doc, image).unwrap();
    assert_eq!(exported_png_pixels(&bytes), vec![255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
}

/// Save and reopen a synthetic image before checking both export entry points.
fn decode_fixture(dict: Dict, samples: Vec<u8>) -> (Document, pdfcraft_cos::ObjRef) {
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |_| Stream::from_raw(dict, samples));
    let doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc)[0].clone();
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let xo = doc.resolve(res.as_dict().unwrap().get(b"XObject").unwrap());
    let image = xo.as_dict().unwrap().iter().next().unwrap().1.as_ref().unwrap();
    (doc, image)
}

fn assert_decode_pixels(dict: Dict, samples: Vec<u8>, expected: &[u8]) {
    let (doc, image) = decode_fixture(dict, samples);
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(out.images.len(), 1);
    assert_eq!(exported_png_pixels(&out.images[0].data), expected);
    let (ext, bytes) = image_file(&doc, image).unwrap();
    assert_eq!(ext, "png");
    assert_eq!(exported_png_pixels(&bytes), expected);
}

fn decode_array(values: &[f64]) -> Object {
    Object::Array(values.iter().copied().map(Object::Real).collect())
}

#[test]
fn lossless_decode_maps_each_component_before_colour_conversion() {
    for (space, samples, decode, expected) in [
        ("DeviceRGB", vec![0, 64, 255], vec![1., 0., 0., 1., 0., 1.], [255, 64, 255]),
        ("DeviceRGB", vec![0, 64, 255], vec![0., 1., 1., 0., 0., 1.], [0, 191, 255]),
        ("DeviceGray", vec![0], vec![0.2, 0.8], [51, 51, 51]),
        ("DeviceGray", vec![128], vec![-1., 2.], [129, 129, 129]),
        ("DeviceCMYK", vec![0, 0, 0, 0], vec![0., 1., 1., 0., 0., 1., 0., 1.], [255, 0, 255]),
    ] {
        let mut dict = image_dict(1, 1, space, 8);
        dict.set(b"Decode".to_vec(), decode_array(&decode));
        assert_decode_pixels(dict, samples, &expected);
    }
}

#[test]
fn lossless_decode_scales_packed_samples_by_their_bit_depth() {
    let mut dict = image_dict(4, 1, "DeviceGray", 2);
    dict.set(b"Decode".to_vec(), decode_array(&[0.2, 0.8]));
    assert_decode_pixels(dict, vec![0x1b], &[51, 51, 51, 102, 102, 102, 153, 153, 153, 204, 204, 204]);
}

#[test]
fn lossless_decode_identity_and_defaults_keep_depth_and_row_padding() {
    for (bpc, samples, expected) in [
        (1, vec![0x7f, 0xff], vec![0, 0, 0, 255, 255, 255]),
        (2, vec![0x7f, 0xbf], vec![85, 85, 85, 170, 170, 170]),
        (4, vec![0x5f, 0xaf], vec![85, 85, 85, 170, 170, 170]),
        (8, vec![85, 170], vec![85, 85, 85, 170, 170, 170]),
        (16, vec![85, 255, 170, 0], vec![85, 85, 85, 170, 170, 170]),
    ] {
        for decode in [None, Some(Object::Null), Some(decode_array(&[0., 1.]))] {
            let mut dict = image_dict(1, 2, "DeviceGray", bpc);
            if let Some(decode) = decode {
                dict.set(b"Decode".to_vec(), decode);
            }
            assert_decode_pixels(dict, samples.clone(), &expected);
        }
    }
}

#[test]
fn lossless_indexed_decode_rounds_in_index_units_then_clamps() {
    let palette = vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
    for (bpc, samples, decode, expected) in [
        (2, vec![0x1b], Some(vec![3., 0.]), vec![100, 110, 120, 70, 80, 90, 40, 50, 60, 10, 20, 30]),
        (2, vec![0x1b], Some(vec![-1., 5.]), vec![10, 20, 30, 40, 50, 60, 100, 110, 120, 100, 110, 120]),
        (2, vec![0x1b], Some(vec![0.5, 0.5]), vec![40, 50, 60, 40, 50, 60, 40, 50, 60, 40, 50, 60]),
        (8, vec![0, 1, 2, 255], None, vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]),
        // Existing 16-bit policy retains the high byte, 42 / 255 * 3 < 0.5.
        (16, vec![0x2a, 0xab, 0, 0, 255, 255, 128, 0], Some(vec![0., 3.]), vec![10, 20, 30, 10, 20, 30, 100, 110, 120, 70, 80, 90]),
    ] {
        let (mut doc, image) = indexed_export_fixture(Object::Int(3), palette.clone(), false, false, bpc, samples);
        if let Some(decode) = decode {
            let Object::Stream(mut stream) = (*doc.get(image)).clone() else { panic!() };
            stream.dict.set(b"Decode".to_vec(), decode_array(&decode));
            doc.set(image, Object::Stream(stream));
        }
        let doc = reopen(&doc);
        let out = extract_images(&doc, &[0], 0);
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        assert_eq!(exported_png_pixels(&out.images[0].data), expected);
        let (_, bytes) = image_file(&doc, out.images[0].object).unwrap();
        assert_eq!(exported_png_pixels(&bytes), expected);
    }
}

#[test]
fn lossless_decode_keeps_colour_key_comparisons_in_raw_samples() {
    let mut dict = image_dict(2, 1, "DeviceGray", 8);
    dict.set(b"Decode".to_vec(), decode_array(&[0.2, 0.8]));
    dict.set(b"Mask".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0)]));
    assert_decode_pixels(dict, vec![0, 255], &[51, 51, 51, 0, 204, 204, 204, 255]);

    let (mut doc, image) = indexed_export_fixture(Object::Int(1), vec![255, 0, 0, 0, 0, 255], false, false, 2, vec![0x1b]);
    let Object::Stream(mut stream) = (*doc.get(image)).clone() else { panic!() };
    stream.dict.set(b"Decode".to_vec(), decode_array(&[3., 0.]));
    stream.dict.set(b"Mask".to_vec(), Object::Array(vec![Object::Int(2), Object::Int(2)]));
    doc.set(image, Object::Stream(stream));
    let doc = reopen(&doc);
    let out = extract_images(&doc, &[0], 0);
    let expected = [0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 0, 255];
    assert_eq!(exported_png_pixels(&out.images[0].data), expected);
    let (_, bytes) = image_file(&doc, out.images[0].object).unwrap();
    assert_eq!(exported_png_pixels(&bytes), expected);
}

#[test]
fn lossless_decode_resolves_indirect_arrays_and_endpoints() {
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let lo = doc.add(Object::Real(0.2));
        let hi = doc.add(Object::Real(0.8));
        let decode = doc.add(Object::Array(vec![Object::Ref(lo), Object::Ref(hi)]));
        let mut dict = image_dict(1, 1, "DeviceGray", 8);
        dict.set(b"Decode".to_vec(), Object::Ref(decode));
        Stream::from_raw(dict, vec![0])
    });
    let doc = reopen(&doc);
    let out = extract_images(&doc, &[0], 0);
    assert_eq!(exported_png_pixels(&out.images[0].data), [51, 51, 51]);
    let (_, bytes) = image_file(&doc, out.images[0].object).unwrap();
    assert_eq!(exported_png_pixels(&bytes), [51, 51, 51]);

    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let decode = doc.add(Object::Null);
        let mut dict = image_dict(1, 1, "DeviceGray", 8);
        dict.set(b"Decode".to_vec(), Object::Ref(decode));
        Stream::from_raw(dict, vec![64])
    });
    let doc = reopen(&doc);
    let out = extract_images(&doc, &[0], 0);
    assert_eq!(exported_png_pixels(&out.images[0].data), [64, 64, 64]);
    let (_, bytes) = image_file(&doc, out.images[0].object).unwrap();
    assert_eq!(exported_png_pixels(&bytes), [64, 64, 64]);
}

#[test]
fn lossless_decode_interpolation_avoids_endpoint_difference_overflow() {
    let (mut doc, image) = decode_fixture(image_dict(3, 1, "DeviceGray", 8), vec![0, 64, 255]);
    let Object::Stream(mut stream) = (*doc.get(image)).clone() else { panic!() };
    stream.dict.set(b"Decode".to_vec(), decode_array(&[-f64::MAX, f64::MAX]));
    doc.set(image, Object::Stream(stream));
    let expected = [0, 0, 0, 0, 0, 0, 255, 255, 255];
    let out = extract_images(&doc, &[0], 0);
    assert_eq!(exported_png_pixels(&out.images[0].data), expected);
    let (_, bytes) = image_file(&doc, image).unwrap();
    assert_eq!(exported_png_pixels(&bytes), expected);
}

#[test]
fn lossless_decode_falls_back_to_the_default_mapping_when_malformed() {
    for (space, samples, decode, expected) in [
        ("DeviceRGB", vec![0, 64, 255], decode_array(&[1., 0.]), [0, 64, 255]),
        ("DeviceGray", vec![64], Object::name("bad"), [64, 64, 64]),
        ("DeviceGray", vec![64], decode_array(&[]), [64, 64, 64]),
        ("DeviceGray", vec![64], decode_array(&[0.]), [64, 64, 64]),
        ("DeviceGray", vec![64], decode_array(&[1., 0., 0., 1.]), [64, 64, 64]),
        ("DeviceGray", vec![64], Object::Array(vec![Object::Int(1), Object::name("bad")]), [64, 64, 64]),
        ("DeviceGray", vec![64], Object::Array(vec![Object::Int(1), Object::Null]), [64, 64, 64]),
    ] {
        let mut dict = image_dict(1, 1, space, 8);
        dict.set(b"Decode".to_vec(), decode);
        assert_decode_pixels(dict, samples, &expected);
    }
    // Non-finite reals cannot be serialized as PDF numbers. Exercise the in-memory input.
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut dict = image_dict(1, 1, "DeviceGray", 8);
        dict.set(b"Decode".to_vec(), decode_array(&[1., value]));
        let (mut doc, image) = decode_fixture(image_dict(1, 1, "DeviceGray", 8), vec![64]);
        doc.set(image, Object::Stream(Stream::from_raw(dict, vec![64])));
        let out = extract_images(&doc, &[0], 0);
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        assert_eq!(exported_png_pixels(&out.images[0].data), [64, 64, 64]);
        let (_, bytes) = image_file(&doc, image).unwrap();
        assert_eq!(exported_png_pixels(&bytes), [64, 64, 64]);
    }
}

/// An 8×8 baseline JPEG of one flat colour with four components, stored as `samples`, and an
/// Adobe APP14 segment with `transform` (0: CMYK, 2: YCCK).
fn flat_four_component_jpeg(samples: [u8; 4], transform: u8) -> Vec<u8> {
    fn put(bits: &mut Vec<bool>, value: u32, n: u32) {
        bits.extend((0..n).rev().map(|i| value >> i & 1 == 1));
    }
    let mut v = vec![0xFF, 0xD8];
    v.extend_from_slice(&[0xFF, 0xEE, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, transform]);
    v.extend_from_slice(&[0xFF, 0xDB, 0, 67, 0]);
    v.extend_from_slice(&[1; 64]);
    v.extend_from_slice(&[0xFF, 0xC0, 0, 20, 8, 0, 8, 0, 8, 4]);
    for id in 1..=4 {
        v.extend_from_slice(&[id, 0x11, 0]);
    }
    // DC table: categories 0 to 11 with four-bit codes equal to the category. AC table: EOB, "0".
    v.extend_from_slice(&[0xFF, 0xC4, 0, 31, 0x00, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v.extend(0..12u8);
    v.extend_from_slice(&[0xFF, 0xC4, 0, 20, 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v.extend_from_slice(&[0xFF, 0xDA, 0, 14, 4, 1, 0, 2, 0, 3, 0, 4, 0, 0, 63, 0]);
    let mut bits = Vec::new();
    for s in samples {
        // With every quantiser 1, a flat block's DC coefficient is 8 × (sample − 128).
        let dc = (i32::from(s) - 128) * 8;
        let category = 32 - dc.unsigned_abs().leading_zeros();
        put(&mut bits, category, 4);
        put(&mut bits, if dc < 0 { (dc + (1 << category) - 1) as u32 } else { dc as u32 }, category);
        put(&mut bits, 0, 1);
    }
    bits.resize(bits.len().div_ceil(8) * 8, true);
    for byte in bits.chunks(8).map(|b| b.iter().fold(0u8, |a, &x| a << 1 | u8::from(x))) {
        v.push(byte);
        if byte == 0xFF {
            v.push(0);
        }
    }
    v.extend_from_slice(&[0xFF, 0xD9]);
    v
}

#[test]
fn cmyk_and_ycck_jpegs_export_in_the_colours_the_page_shows() {
    // Issue #1640: in a PDF a CMYK JPEG's samples are ink amounts, inverted only by its /Decode,
    // while JPEG decoders and image viewers read them inverted (Adobe's convention for files).
    // Exported cyan came out red. YCCK samples (Y 179, Cb 171, Cr 1) are cyan ink too.
    let inverting = Object::Array([1, 0, 1, 0, 1, 0, 1, 0].map(Object::Int).to_vec());
    for (what, samples, transform, decode, masked) in [
        ("CMYK", [255, 0, 0, 0], 0, None, true),
        ("YCCK", [179, 171, 1, 0], 2, None, true),
        ("inverted CMYK with an inverting /Decode", [0, 255, 255, 255], 0, Some(&inverting), true),
        ("CMYK without a mask", [255, 0, 0, 0], 0, None, false),
        ("inverted CMYK with an inverting /Decode, without a mask", [0, 255, 255, 255], 0, Some(&inverting), false),
    ] {
        let jpeg = flat_four_component_jpeg(samples, transform);
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mut d = image_dict(8, 8, "DeviceCMYK", 8);
            d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
            if let Some(decode) = decode {
                d.set(b"Decode".to_vec(), decode.clone());
            }
            if masked {
                let m = doc.add(Object::Stream(Stream::from_raw(image_dict(8, 8, "DeviceGray", 8), vec![255; 64])));
                d.set(b"SMask".to_vec(), Object::Ref(m));
            }
            Stream::from_raw(d, jpeg.clone())
        });
        let (ext, rgba) = exported_rgba(&doc);
        assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[0] <= 6 && p[1] >= 249 && p[2] >= 249), "{what}: {:?}", &rgba[..4]);
        if decode.is_some() && !masked {
            // Inverted like an image file expects: still written as is.
            assert_eq!((ext, &extract_images(&doc, &[0], 0).images[0].data), ("jpg", &jpeg), "{what}");
        }
    }
}

/// A 60 x 20 JPEG at `dpi` x 72 dpi, tagged with EXIF `orientation` (6: shown turned 90 degrees
/// clockwise).
pub(crate) fn phone_jpeg(orientation: u8, dpi: u16) -> Vec<u8> {
    let rgb = craft_image_codecs::Image::from_u8(60, 20, craft_image_codecs::ChannelLayout::Rgb, vec![20; 60 * 20 * 3]).unwrap();
    let jpeg = craft_image_codecs::encode(&rgb, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let mut exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend_from_slice(&[orientation, 0, 0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    // JFIF APP0 with pixel density in inches (`dpi` x 72 dpi).
    out.extend_from_slice(&[0xff, 0xe0, 0x00, 0x10]);
    out.extend_from_slice(b"JFIF\0\x01\x01\x01");
    out.extend_from_slice(&dpi.to_be_bytes());
    out.extend_from_slice(&72u16.to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[test]
fn a_jpeg_with_an_exif_orientation_becomes_an_upright_page() {
    let doc = reopen(&from_images(&[("photo.jpg".into(), phone_jpeg(6, 144)), ("plain.jpg".into(), phone_jpeg(1, 72))]).unwrap());
    // Stored 60 x 20 px at 144 x 72 dpi; turned it is 20 x 60 px at 72 x 144 dpi: 20 x 30 pt.
    let m0 = media(&pages(&doc)[0]);
    assert!((m0[2] - 20.0).abs() < 0.01 && (m0[3] - 30.0).abs() < 0.01, "{m0:?}");
    let img = image_of(&doc, 0);
    assert_eq!((img.int(b"Width"), img.int(b"Height")), (Some(20), Some(60)));
    // "As stored" stays as it is.
    let m1 = media(&pages(&doc)[1]);
    assert!((m1[2] - 60.0).abs() < 0.01 && (m1[3] - 20.0).abs() < 0.01, "{m1:?}");
    let img = image_of(&doc, 1);
    assert_eq!((img.int(b"Width"), img.int(b"Height")), (Some(60), Some(20)));
}

#[test]
fn a_cyclic_indexed_colour_space_is_refused() {
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    // 5 0 obj [/Indexed 5 0 R 255 <00>]: the base is the indexed space itself.
    let cs = doc.add(Object::Null);
    doc.set(cs, Object::Array(vec![Object::name("Indexed"), Object::Ref(cs), Object::Int(255), Object::String(PdfString::literal(vec![0]))]));
    with_image(&mut doc, |_| {
        let mut dict = image_dict(1, 1, "DeviceGray", 8);
        dict.set(b"ColorSpace".to_vec(), Object::Ref(cs));
        Stream::from_raw(dict, vec![0])
    });
    let out = extract_images(&doc, &[0], 0);
    assert!(out.images.is_empty());
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
}

/// A baseline TIFF of one uncompressed strip of 1-bit samples, `packed` rows each starting on a
/// byte, 0 for black (BlackIsZero; TIFF 6.0, section 3): the `tiff` crate writes no 1-bit images.
fn one_bit_tiff(w: u32, h: u32, packed: &[u8]) -> Vec<u8> {
    // Tag, type (3 SHORT, 4 LONG), value; the strip follows the IFD.
    let entries: [(u16, u16, u32); 8] =
        [(256, 4, w), (257, 4, h), (258, 3, 1), (259, 3, 1), (262, 3, 1), (273, 4, 0), (278, 4, h), (279, 4, packed.len() as u32)];
    let strip = 8 + 2 + entries.len() as u32 * 12 + 4;
    let mut out = b"II*\0".to_vec();
    out.extend(8u32.to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    for (tag, kind, value) in entries {
        let value = if tag == 273 { strip } else { value };
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        match kind {
            3 => out.extend((value as u16).to_le_bytes().into_iter().chain([0, 0])),
            _ => out.extend(value.to_le_bytes()),
        }
    }
    out.extend(0u32.to_le_bytes());
    out.extend_from_slice(packed);
    out
}

/// A bilevel TIFF (one bit a sample) stays one bit, stored as Group 4 when that is smaller, and
/// exports as its picture.
#[test]
fn a_one_bit_tiff_is_stored_as_group_4() {
    let (w, h) = (1200u32, 240u32);
    let bits = strokes(w, h);
    let stride = (w as usize).div_ceil(8);
    let picture: Vec<bool> =
        (0..(w * h) as usize).map(|i| bits[i / w as usize * stride + i % w as usize / 8] & (0x80 >> (i % w as usize % 8)) != 0).collect();
    let doc = from_images(&[("scan.tif".into(), one_bit_tiff(w, h, &bits))]).unwrap();
    let im = image_of(&doc, 0);
    assert_eq!((im.int(b"BitsPerComponent"), im.name(b"Filter")), (Some(1), Some(&b"CCITTFaxDecode"[..])));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(exported_white(&out.images[0].data), picture);
}

/// A TIFF of `pages` 64×64 gray pages, then (with `unreadable`) one whose samples Create can't read.
fn gray_tiff(pages: usize, unreadable: bool) -> Vec<u8> {
    let mut ifds = Vec::with_capacity(pages + usize::from(unreadable));
    for _ in 0..pages {
        let mut ifd = craft_tiff::IfdBuilder::new()
            .with(craft_tiff::tags::IMAGE_WIDTH, craft_tiff::Value::Long(vec![64]))
            .with(craft_tiff::tags::IMAGE_LENGTH, craft_tiff::Value::Long(vec![64]))
            .with(craft_tiff::tags::BITS_PER_SAMPLE, craft_tiff::Value::Short(vec![8]))
            .with(craft_tiff::tags::COMPRESSION, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::PHOTOMETRIC, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::SAMPLES_PER_PIXEL, craft_tiff::Value::Short(vec![1]));
        ifd.set_image(craft_tiff::ImageData::Strips { rows_per_strip: 64, strips: vec![vec![128; 64 * 64]] });
        ifds.push(ifd);
    }
    if unreadable {
        // 32-bit IEEE float RGB (SampleFormat = 3), unreadable by Create.
        let mut ifd = craft_tiff::IfdBuilder::new()
            .with(craft_tiff::tags::IMAGE_WIDTH, craft_tiff::Value::Long(vec![1]))
            .with(craft_tiff::tags::IMAGE_LENGTH, craft_tiff::Value::Long(vec![1]))
            .with(craft_tiff::tags::BITS_PER_SAMPLE, craft_tiff::Value::Short(vec![32, 32, 32]))
            .with(craft_tiff::tags::COMPRESSION, craft_tiff::Value::Short(vec![1]))
            .with(craft_tiff::tags::PHOTOMETRIC, craft_tiff::Value::Short(vec![2]))
            .with(craft_tiff::tags::SAMPLES_PER_PIXEL, craft_tiff::Value::Short(vec![3]))
            .with(craft_tiff::tags::SAMPLE_FORMAT, craft_tiff::Value::Short(vec![3, 3, 3]));
        let f = 0.5f32.to_le_bytes();
        let px: Vec<u8> = [f, f, f].concat();
        ifd.set_image(craft_tiff::ImageData::Strips { rows_per_strip: 1, strips: vec![px] });
        ifds.push(ifd);
    }
    craft_tiff::TiffWriter::new(craft_tiff::ByteOrder::Little, false).write(&ifds).unwrap()
}

/// Many small IFDs can each decode to a large page: the pages a TIFF keeps in memory together
/// are bounded, and embedding one image reads only its first page.
#[test]
fn tiff_pages_are_decoded_within_a_total_budget() {
    let tif = gray_tiff(3, false);
    assert!(matches!(tiff_pages_within("t.tif", &tif, usize::MAX, 10_000), Err(CreateError::Image(..))), "12 KiB of pages past a 10 KB budget");
    assert_eq!(tiff_pages_within("t.tif", &tif, usize::MAX, 20_000).unwrap().len(), 3);
    let tif = gray_tiff(1, true);
    let mut doc = Document::new_empty();
    assert!(image_xobject(&mut doc, "t.tif", &tif).is_ok(), "the unreadable last page is never decoded");
}

/// A one-pixel GIF on a `w`×`h` logical screen: the decoder paints it on a canvas that size.
fn gif_on_screen(w: u16, h: u16) -> Vec<u8> {
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&w.to_le_bytes());
    gif.extend_from_slice(&h.to_le_bytes());
    gif.extend_from_slice(&[0x80, 0, 0, 0xFF, 0xFF, 0xFF, 0, 0, 0]);
    gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3B]);
    gif
}

/// The decoder's own limit lets a 74-byte GIF ask for a canvas of hundreds of MB, which the
/// conversion then copies; a screen past [`MAX_GIF_PIXELS`] is refused before decoding.
#[test]
fn a_tiny_gif_on_a_huge_screen_is_refused() {
    assert!(matches!(from_images(&[("big.gif".into(), gif_on_screen(4200, 4100))]), Err(CreateError::Image(..))));
    let doc = reopen(&from_images(&[("small.gif".into(), gif_on_screen(40, 30))]).unwrap());
    assert_eq!(media(&pages(&doc)[0]), [0.0, 0.0, 40.0, 30.0]);
}

#[derive(Clone, Copy)]
enum TestPngColor {
    Grayscale,
    Rgb,
    Indexed,
}

#[derive(Clone, Copy)]
enum TestPngDepth {
    One,
    Eight,
}

fn zlib_uncompressed(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(65_535).collect() };
    for (i, chunk) in chunks.iter().enumerate() {
        let last = u8::from(i + 1 == chunks.len());
        let len = chunk.len() as u16;
        out.push(last);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    out.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    out
}

/// A PNG of `w` × `h` samples `data` in `color` at `depth`, with a palette or an ICC profile.
fn png_of(w: u32, h: u32, color: TestPngColor, depth: TestPngDepth, data: &[u8], palette: Option<Vec<u8>>, icc: Option<Vec<u8>>) -> Vec<u8> {
    let color_byte = match color {
        TestPngColor::Grayscale => 0u8,
        TestPngColor::Rgb => 2,
        TestPngColor::Indexed => 3,
    };
    let bit_depth = match depth {
        TestPngDepth::One => 1u8,
        TestPngDepth::Eight => 8,
    };
    let row_bytes = match (color, depth) {
        (TestPngColor::Grayscale | TestPngColor::Indexed, TestPngDepth::One) => (w as usize).div_ceil(8),
        (TestPngColor::Grayscale | TestPngColor::Indexed, TestPngDepth::Eight) => w as usize,
        (TestPngColor::Rgb, TestPngDepth::Eight) => w as usize * 3,
        (TestPngColor::Rgb, TestPngDepth::One) => panic!("one-bit RGB is not a valid PNG test fixture"),
    };
    let mut raw = Vec::with_capacity((1 + row_bytes) * h as usize);
    for row in data.chunks_exact(row_bytes) {
        raw.push(0); // filter type None
        raw.extend_from_slice(row);
    }
    let idat = zlib_uncompressed(&raw);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[bit_depth, color_byte, 0, 0, 0]);
    push_png_chunk(&mut out, *b"IHDR", &ihdr);
    if let Some(icc) = icc {
        let compressed = zlib_uncompressed(&icc);
        let mut iccp = b"test\0\0".to_vec();
        iccp.extend_from_slice(&compressed);
        push_png_chunk(&mut out, *b"iCCP", &iccp);
    }
    if let Some(palette) = palette {
        push_png_chunk(&mut out, *b"PLTE", &palette);
    }
    push_png_chunk(&mut out, *b"IDAT", &idat);
    push_png_chunk(&mut out, *b"IEND", &[]);
    out
}

/// Rows of `w` one-bit samples (1 white), each on a new byte: lines of glyphs drawn from a few
/// shapes at uneven spacing, whose edges move a pixel now and then, as a scan of text has them.
/// (Clean, evenly spaced strokes favour Flate over Group 4.)
fn strokes(w: u32, h: u32) -> Vec<u8> {
    let stride = (w as usize).div_ceil(8);
    let mut data = vec![0xFF; stride * h as usize];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (w, h) = (w as usize, h as usize);
    for line in (4..h.saturating_sub(18)).step_by(24) {
        let mut x = 8;
        while x + 16 < w {
            let wide = 5 + (next() % 4) as usize;
            let shape = next() % 4;
            let mut fill = |x0: usize, x1: usize, y0: usize, y1: usize| {
                for y in line + y0..line + y1 {
                    let ragged = |r: u64| match r % 8 {
                        0 => 0,
                        1 => 2,
                        _ => 1,
                    };
                    let (left, right) = ((x + x0 + 1).saturating_sub(ragged(next())), x + x1 + ragged(next()));
                    for xx in left..right.saturating_sub(1).min(w) {
                        data[y * stride + xx / 8] &= !(0x80 >> (xx % 8));
                    }
                }
            };
            match shape {
                0 => fill(0, 2, 0, 14),
                1 => {
                    fill(0, wide, 4, 6);
                    fill(0, wide, 12, 14);
                    fill(0, 2, 4, 14);
                    fill(wide - 2, wide, 4, 14);
                }
                2 => {
                    fill(0, 2, 4, 14);
                    fill(wide - 2, wide, 6, 14);
                    fill(0, wide - 1, 4, 6);
                }
                _ => {
                    fill(0, 2, 7, 14);
                    fill(0, 2, 2, 4);
                }
            }
            x += wide + 2 + (next() % 2) as usize + if next() % 6 == 0 { 7 } else { 0 };
        }
    }
    data
}

/// The one-bit samples (true for white) a Group 4 image stream decodes to, through an
/// independent decoder.
fn g4_rows(s: &Stream) -> Vec<Vec<bool>> {
    struct Rows(Vec<Vec<bool>>, Vec<bool>, usize);
    impl hayro_ccitt::Decoder for Rows {
        fn push_pixel(&mut self, white: bool) {
            self.1.push(white);
        }
        fn push_pixel_chunk(&mut self, white: bool, chunks: u32) {
            self.1.extend(std::iter::repeat_n(white, chunks as usize * 8));
        }
        fn next_line(&mut self) {
            let mut row = std::mem::take(&mut self.1);
            row.truncate(self.2);
            self.0.push(row);
        }
    }
    let (w, h) = (s.dict.int(b"Width").unwrap() as u32, s.dict.int(b"Height").unwrap() as u32);
    let settings = hayro_ccitt::DecodeSettings {
        columns: w,
        rows: h,
        end_of_block: true,
        end_of_line: false,
        rows_are_byte_aligned: false,
        encoding: hayro_ccitt::EncodingMode::Group4,
        invert_black: false,
    };
    let mut out = Rows(Vec::new(), Vec::new(), w as usize);
    hayro_ccitt::decode(&s.raw, &mut out, &mut hayro_ccitt::DecoderContext::new(settings)).unwrap();
    out.0
}

fn image_stream(doc: &Document, page: usize) -> Stream {
    let p = &pages(doc)[page];
    let res = doc.resolve(p.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    match &*doc.resolve(xo.get(b"Im0").unwrap()) {
        Object::Stream(s) => s.clone(),
        _ => panic!("not an image"),
    }
}

/// Black-and-white pictures are stored at one bit per pixel, as CCITT Group 4 when that is
/// smaller, whichever way the file holds them: a 1-bit PNG (which decodes to eight bits), eight-bit
/// grey of only black and white, a two-colour palette, black-and-white RGB. The bits are the
/// picture's. A grey profile stays; a picture with any other shade, colour, or an RGB profile is
/// stored as before.
#[test]
fn black_and_white_images_are_stored_at_one_bit() {
    use TestPngColor as ColorType;
    use TestPngDepth as BitDepth;
    let (w, h) = (1200u32, 240u32);
    let bits = strokes(w, h);
    let stride = (w as usize).div_ceil(8);
    let white = |x: usize, y: usize| bits[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
    let expected: Vec<Vec<bool>> = (0..h as usize).map(|y| (0..w as usize).map(|x| white(x, y)).collect()).collect();
    let grey: Vec<u8> = expected.iter().flatten().map(|&wh| if wh { 255 } else { 0 }).collect();
    let rgb: Vec<u8> = grey.iter().flat_map(|&v| [v, v, v]).collect();
    let pictures = [
        png_of(w, h, ColorType::Grayscale, BitDepth::One, &bits, None, None),
        png_of(w, h, ColorType::Grayscale, BitDepth::Eight, &grey, None, None),
        png_of(w, h, ColorType::Indexed, BitDepth::One, &bits.iter().map(|b| !b).collect::<Vec<_>>(), Some(vec![255, 255, 255, 0, 0, 0]), None),
        png_of(w, h, ColorType::Rgb, BitDepth::Eight, &rgb, None, None),
        png_of(w, h, ColorType::Grayscale, BitDepth::One, &bits, None, Some(icc_profile(b"GRAY"))),
    ];
    let files: Vec<(String, Vec<u8>)> = pictures.into_iter().enumerate().map(|(i, p)| (format!("{i}.png"), p)).collect();
    let doc = reopen(&from_images(&files).unwrap());
    for page in 0..5 {
        let s = image_stream(&doc, page);
        assert_eq!((s.dict.int(b"BitsPerComponent"), s.dict.name(b"Filter")), (Some(1), Some(&b"CCITTFaxDecode"[..])), "page {page}");
        assert_eq!(g4_rows(&s), expected, "page {page}");
        assert!(s.raw.len() < bits.len(), "page {page}: {} bytes, smaller than its one-bit samples", s.raw.len());
    }
    assert_eq!(image_of(&doc, 3).name(b"ColorSpace"), Some(&b"DeviceGray"[..]), "black-and-white RGB becomes grey");
    assert_eq!(icc_of(&doc, &image_of(&doc, 4)).map(|(n, ..)| n), Some(1), "the grey profile stays");

    // Another shade, colour, an RGB profile: as before. A tiny picture: one bit, but Flate.
    let mut shaded = grey.clone();
    shaded[5] = 128;
    let mut coloured = rgb.clone();
    coloured[0] = 200;
    let others = [
        png_of(w, h, ColorType::Grayscale, BitDepth::Eight, &shaded, None, None),
        png_of(w, h, ColorType::Rgb, BitDepth::Eight, &coloured, None, None),
        png_of(w, h, ColorType::Rgb, BitDepth::Eight, &rgb, None, Some(icc_profile(b"RGB "))),
        png_of(2, 2, ColorType::Grayscale, BitDepth::Eight, &[0, 255, 255, 0], None, None),
    ];
    let files: Vec<(String, Vec<u8>)> = others.into_iter().enumerate().map(|(i, p)| (format!("o{i}.png"), p)).collect();
    let doc = reopen(&from_images(&files).unwrap());
    let kept: Vec<(Option<i64>, Option<Vec<u8>>)> =
        (0..4).map(|p| (image_of(&doc, p).int(b"BitsPerComponent"), image_of(&doc, p).name(b"Filter").map(<[u8]>::to_vec))).collect();
    assert_eq!(
        kept[..3],
        [(Some(8), Some(b"FlateDecode".to_vec())), (Some(8), Some(b"FlateDecode".to_vec())), (Some(8), Some(b"FlateDecode".to_vec()))]
    );
    assert_eq!(kept[3], (Some(1), Some(b"FlateDecode".to_vec())), "Group 4 isn't smaller for 2 × 2");
}

/// The pixels of an exported PNG (RGB), as true for white.
fn exported_white(png_data: &[u8]) -> Vec<bool> {
    let img = craft_image_codecs::decode_as_with(craft_image_codecs::Format::Png, png_data, &craft_image_codecs::DecodeOptions::default()).unwrap();
    assert_eq!(img.layout(), craft_image_codecs::ChannelLayout::Rgb);
    img.as_u8().unwrap().as_chunks::<3>().0.iter().map(|p| *p == [255, 255, 255]).collect()
}

/// Export ▸ Images reads CCITT fax images: a page created from a 1-bit PNG (Group 4 now) exports as
/// the picture, as does the picture coded the other way round with /BlackIs1, the picture with its
/// filter and parameters in arrays, with /K and /Columns given by reference, with a /Rows below its
/// height, and behind another filter (its parameters by reference too). One whose /Columns aren't
/// its width is skipped, not misread.
#[test]
fn ccitt_fax_images_export_as_their_picture() {
    use TestPngColor as ColorType;
    use TestPngDepth as BitDepth;
    let (w, h) = (1200u32, 240u32);
    let bits = strokes(w, h);
    let stride = (w as usize).div_ceil(8);
    let picture: Vec<bool> =
        (0..h as usize).flat_map(|y| (0..w as usize).map(move |x| (y, x))).map(|(y, x)| bits[y * stride + x / 8] & (0x80 >> (x % 8)) != 0).collect();
    let mut doc = from_images(&[("scan.png".into(), png_of(w, h, ColorType::Grayscale, BitDepth::One, &bits, None, None))]).unwrap();
    assert_eq!(image_of(&doc, 0).name(b"Filter"), Some(&b"CCITTFaxDecode"[..]));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(exported_white(&out.images[0].data), picture);

    // The same picture coded with 1 for black, which /BlackIs1 says.
    let r = {
        let page = pdfcraft_model::pages(&doc)[0].clone();
        let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
        xo.get(b"Im0").and_then(Object::as_ref).unwrap()
    };
    let base = image_of(&doc, 0);
    let with = |black_is_1: bool, columns: i64, data: Vec<u8>| {
        let mut d = base.clone();
        let mut parms = Dict::new();
        parms.set(b"K".to_vec(), Object::Int(-1));
        parms.set(b"Columns".to_vec(), Object::Int(columns));
        parms.set(b"Rows".to_vec(), Object::Int(i64::from(h)));
        parms.set(b"BlackIs1".to_vec(), Object::Bool(black_is_1));
        d.set(b"DecodeParms".to_vec(), Object::Dict(parms));
        d.remove(b"Length");
        Stream::from_raw(d, data)
    };
    let inverted: Vec<u8> = bits.iter().map(|b| !b).collect();
    let stream = with(true, i64::from(w), pdfcraft_filters::encode_g4(&inverted, w, h).unwrap());
    doc.set(r, Object::Stream(stream));
    let out = extract_images(&doc, &[0], 0);
    assert_eq!(exported_white(&out.images[0].data), picture, "BlackIs1");

    let mut stream = with(false, i64::from(w), pdfcraft_filters::encode_g4(&bits, w, h).unwrap());
    let parms = stream.dict.get(b"DecodeParms").cloned().unwrap();
    stream.dict.set(b"DecodeParms".to_vec(), Object::Array(vec![parms]));
    stream.dict.set(b"Filter".to_vec(), Object::Array(vec![Object::name("CCITTFaxDecode")]));
    doc.set(r, Object::Stream(stream));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(exported_white(&out.images[0].data), picture, "in arrays");

    let mut stream = with(false, i64::from(w), pdfcraft_filters::encode_g4(&bits, w, h).unwrap());
    let mut parms = stream.dict.get(b"DecodeParms").and_then(Object::as_dict).cloned().unwrap();
    parms.set(b"K".to_vec(), Object::Ref(doc.add(Object::Int(-1))));
    parms.set(b"Columns".to_vec(), Object::Ref(doc.add(Object::Int(i64::from(w)))));
    parms.set(b"Rows".to_vec(), Object::Int(1));
    stream.dict.set(b"DecodeParms".to_vec(), Object::Dict(parms));
    doc.set(r, Object::Stream(stream));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(exported_white(&out.images[0].data), picture, "/K and /Columns by reference, /Rows 1");

    // Behind another filter, with its parameters second in the array, as 7.4.1 pairs them.
    let g4 = pdfcraft_filters::encode_g4(&bits, w, h).unwrap();
    let hex = g4.iter().map(|b| format!("{b:02x}")).chain([">".to_string()]).collect::<String>().into_bytes();
    for (outer, data) in [("ASCIIHexDecode", hex), ("FlateDecode", pdfcraft_filters::encode_flate(&g4))] {
        let mut stream = with(false, i64::from(w), data);
        let parms = stream.dict.get(b"DecodeParms").cloned().unwrap();
        stream.dict.set(b"DecodeParms".to_vec(), Object::Array(vec![Object::Null, parms]));
        stream.dict.set(b"Filter".to_vec(), Object::Array(vec![Object::name(outer), Object::name("CCITTFaxDecode")]));
        doc.set(r, Object::Stream(stream));
        let out = extract_images(&doc, &[0], 0);
        assert!(out.skipped.is_empty(), "{outer}: {:?}", out.skipped);
        assert_eq!(exported_white(&out.images[0].data), picture, "behind {outer}");
    }
    // Behind Flate with a PNG predictor, whose parameters are given by reference.
    let padded: Vec<u8> = g4.iter().copied().chain(std::iter::repeat_n(0, 16 - g4.len() % 16)).collect();
    let params = pdfcraft_filters::Params { predictor: 12, colors: 1, bits_per_component: 8, columns: 16, early_change: 1 };
    let predicted = pdfcraft_filters::encode(&pdfcraft_filters::Filter::Flate, &params, &padded).unwrap();
    let mut flate_parms = Dict::new();
    flate_parms.set(b"Predictor".to_vec(), Object::Int(12));
    flate_parms.set(b"Columns".to_vec(), Object::Int(16));
    let flate_parms = doc.add(Object::Dict(flate_parms));
    let mut stream = with(false, i64::from(w), predicted);
    let parms = stream.dict.get(b"DecodeParms").cloned().unwrap();
    stream.dict.set(b"DecodeParms".to_vec(), Object::Array(vec![Object::Ref(flate_parms), parms]));
    stream.dict.set(b"Filter".to_vec(), Object::Array(vec![Object::name("FlateDecode"), Object::name("CCITTFaxDecode")]));
    doc.set(r, Object::Stream(stream));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(exported_white(&out.images[0].data), picture, "behind Flate with a predictor given by reference");
    // CCITT before another filter isn't a picture yet.
    let mut stream = with(false, i64::from(w), pdfcraft_filters::encode_flate(&g4));
    stream.dict.set(b"Filter".to_vec(), Object::Array(vec![Object::name("CCITTFaxDecode"), Object::name("FlateDecode")]));
    doc.set(r, Object::Stream(stream));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.images.is_empty() && out.skipped.len() == 1, "CCITT, then Flate: skipped");

    let stream = with(false, i64::from(w) + 8, pdfcraft_filters::encode_g4(&bits, w, h).unwrap());
    doc.set(r, Object::Stream(stream));
    let out = extract_images(&doc, &[0], 0);
    assert!(out.images.is_empty() && out.skipped.len() == 1, "columns other than the width: skipped");
}

/// Group 3 data: rows of run lengths below 64, white first, coded one-dimensionally with T.4's
/// terminating codes (ITU-T T.4 Tables 2 and 3). Each row starts with an end-of-line code with
/// `eol`, then with `tag` a 1 bit (the next row one-dimensional, as `/K` above 0 has it). Fill bits
/// (0s) go where `fill` says.
fn group_3(rows: &[impl AsRef<[u32]>], eol: bool, tag: bool, fill: Fill) -> Vec<u8> {
    // The codes for runs 0 to 63, in order.
    const WHITE: &str = concat!(
        "00110101 000111 0111 1000 1011 1100 1110 1111 10011 10100 00111 01000 001000 000011 110100 110101 101010 101011 ",
        "0100111 0001100 0001000 0010111 0000011 0000100 0101000 0101011 0010011 0100100 0011000 00000010 00000011 00011010 ",
        "00011011 00010010 00010011 00010100 00010101 00010110 00010111 00101000 00101001 00101010 00101011 00101100 00101101 ",
        "00000100 00000101 00001010 00001011 01010010 01010011 01010100 01010101 00100100 00100101 01011000 01011001 01011010 ",
        "01011011 01001010 01001011 00110010 00110011 00110100",
    );
    const BLACK: &str = concat!(
        "0000110111 010 11 10 011 0011 0010 00011 000101 000100 0000100 0000101 0000111 00000100 00000111 000011000 0000010111 ",
        "0000011000 0000001000 00001100111 00001101000 00001101100 00000110111 00000101000 00000010111 00000011000 ",
        "000011001010 000011001011 000011001100 000011001101 000001101000 000001101001 000001101010 000001101011 000011010010 ",
        "000011010011 000011010100 000011010101 000011010110 000011010111 000001101100 000001101101 000011011010 000011011011 ",
        "000001010100 000001010101 000001010110 000001010111 000001100100 000001100101 000001010010 000001010011 000000100100 ",
        "000000110111 000000111000 000000100111 000000101000 000001011000 000001011001 000000101011 000000101100 000001011010 ",
        "000001100110 000001100111",
    );
    let code = |white: bool, run: u32| (if white { WHITE } else { BLACK }).split(' ').nth(run as usize).expect("a run below 64");
    let mut bits = String::new();
    for row in rows {
        // The end-of-line code is 12 bits.
        let ends_code = if fill == Fill::CodeEnd && eol { 12 } else { 0 };
        while fill != Fill::None && !(bits.len() + ends_code).is_multiple_of(8) {
            bits.push('0');
        }
        if eol {
            bits.push_str("000000000001");
        }
        if tag {
            bits.push('1');
        }
        row.as_ref().iter().enumerate().for_each(|(i, run)| bits.push_str(code(i % 2 == 0, *run)));
    }
    bits.as_bytes().chunks(8).map(|c| c.iter().enumerate().fold(0u8, |b, (i, d)| b | (u8::from(*d == b'1') << (7 - i)))).collect()
}

/// `count` text-like pictures `w` by `h` for [`group_3`], from a fixed seed: rows of random runs,
/// long white ones and short black ones, and a row may start black.
fn random_pictures(w: u32, h: u32, count: usize) -> Vec<Vec<Vec<u32>>> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n) as u32
    };
    let mut row = || {
        let (mut runs, mut left) = (Vec::new(), w);
        while left > 0 {
            let run = match runs.len() % 2 {
                0 if runs.is_empty() => random(31),
                0 => 1 + random(30),
                _ => 1 + random(5),
            };
            runs.push(run.min(left));
            left -= run.min(left);
        }
        runs
    };
    (0..count).map(|_| (0..h).map(|_| row()).collect()).collect()
}

/// The picture `rows` of runs (white first) make, `w` by `h`, true where white.
fn white_of(rows: &[Vec<u32>], w: u32, h: u32) -> Vec<bool> {
    let mut white = vec![false; (w * h) as usize];
    for (y, row) in rows.iter().enumerate() {
        let mut x = y * w as usize;
        for (i, run) in row.iter().enumerate() {
            white[x..x + *run as usize].fill(i % 2 == 0);
            x += *run as usize;
        }
    }
    white
}

/// Where [`group_3`] puts fill bits: none; so each row, its end-of-line code first, starts on a
/// byte; or so each end-of-line code ends on one (T.4's fill, as TIFF writes it).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fill {
    None,
    RowStart,
    CodeEnd,
}

/// What Export ▸ Images claims for CCITT and for parameters given by reference, each checked
/// against the same picture stored another way: Group 3 one-dimensional data (`/K 0`) exports as
/// its picture; a CCITT soft mask and a CCITT stencil `/Mask` export as the same masks in Flate;
/// and a Flate image's PNG predictor, and an indexed image's lookup table stream with one, read
/// the same with their `/DecodeParms` given by reference as direct.
#[test]
fn group_3_ccitt_masks_and_parameters_by_reference_export_as_their_picture() {
    use TestPngColor as ColorType;
    use TestPngDepth as BitDepth;
    let (w, h) = (64u32, 16u32);
    let rows: Vec<&[u32]> = (0..h).map(|y| if y % 2 == 0 { &[32u32, 32][..] } else { &[16, 16, 32][..] }).collect();
    let mut bits = vec![0u8; 8 * h as usize];
    for (y, runs) in rows.iter().enumerate() {
        let mut x = 0;
        for (i, run) in runs.iter().enumerate() {
            if i % 2 == 0 {
                (x..x + *run as usize).for_each(|xx| bits[y * 8 + xx / 8] |= 0x80 >> (xx % 8));
            }
            x += *run as usize;
        }
    }
    let picture: Vec<bool> = (0..(w * h) as usize).map(|i| bits[i / 8] & (0x80 >> (i % 8)) != 0).collect();
    let mut doc = from_images(&[("scan.png".into(), png_of(w, h, ColorType::Grayscale, BitDepth::One, &bits, None, None))]).unwrap();
    let r = {
        let page = pdfcraft_model::pages(&doc)[0].clone();
        let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
        xo.get(b"Im0").and_then(Object::as_ref).unwrap()
    };
    let image = |entries: &[(&str, Object)]| {
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(w.into()));
        d.set(b"Height".to_vec(), Object::Int(h.into()));
        for (k, v) in entries {
            d.set(k.as_bytes().to_vec(), v.clone());
        }
        d
    };
    let fax = |k: i64| {
        let mut parms = Dict::new();
        parms.set(b"K".to_vec(), Object::Int(k));
        parms.set(b"Columns".to_vec(), Object::Int(w.into()));
        parms.set(b"Rows".to_vec(), Object::Int(h.into()));
        [("Filter", Object::name("CCITTFaxDecode")), ("DecodeParms", Object::Dict(parms))]
    };
    let grey = |bits: i64| [("BitsPerComponent", Object::Int(bits)), ("ColorSpace", Object::name("DeviceGray"))];

    // One-dimensional (/K 0) plain, with end-of-line codes, with each row on a byte, and with
    // both; mixed (/K 1, each row tagged one-dimensional) with end-of-line codes and without.
    // Byte-aligned with end-of-line codes either way: each code starting on a byte, or ending on
    // one (T.4's fill, as TIFF writes it). /EncodedByteAlign is given by reference once, and so is
    // a /BlackIs1 that inverts the picture.
    let inverted: Vec<bool> = picture.iter().map(|white| !white).collect();
    for (k, eol, fill, align_by_reference, black_is_1) in [
        (0, false, Fill::None, false, false),
        (0, true, Fill::None, false, false),
        (0, false, Fill::RowStart, true, false),
        (0, true, Fill::RowStart, false, false),
        (0, true, Fill::CodeEnd, false, false),
        (1, true, Fill::None, false, false),
        (1, false, Fill::None, false, false),
        (1, true, Fill::CodeEnd, false, false),
        (0, false, Fill::None, false, true),
    ] {
        let mut d = image(&[&grey(1)[..], &fax(k)].concat());
        let align = Object::Bool(fill != Fill::None);
        let align = if align_by_reference { Object::Ref(doc.add(align)) } else { align };
        let inverts = Object::Ref(doc.add(Object::Bool(black_is_1)));
        if let Some(Object::Dict(parms)) = d.get_mut(b"DecodeParms") {
            parms.set(b"EndOfLine".to_vec(), Object::Bool(eol));
            parms.set(b"EncodedByteAlign".to_vec(), align);
            parms.set(b"BlackIs1".to_vec(), inverts);
        }
        doc.set(r, Object::Stream(Stream::from_raw(d, group_3(&rows, eol, k > 0, fill))));
        let case = format!("/K {k}, EndOfLine {eol}, fill {fill:?}, BlackIs1 {black_is_1}");
        let out = extract_images(&doc, &[0], 0);
        assert!(out.skipped.is_empty(), "{case}: {:?}", out.skipped);
        assert_eq!(exported_white(&out.images[0].data), if black_is_1 { inverted.clone() } else { picture.clone() }, "{case}");
    }
    // Byte-aligned rows against /EndOfLine, over several pictures, as how a misreading comes out
    // depends on the picture: no codes (as TIFF's Modified Huffman has it), and /EndOfLine without
    // them; codes, each starting on a byte or ending on one, /EndOfLine or not. Each exports as its
    // picture, and a byte short is reported. The first picture is stripes, every row 32 white then
    // 32 black; the others are text-like rows of random runs.
    let image_with = |doc: &mut Document, k: i64, eol: bool, data: Vec<u8>| {
        let mut d = image(&[&grey(1)[..], &fax(k)].concat());
        if let Some(Object::Dict(parms)) = d.get_mut(b"DecodeParms") {
            parms.set(b"EndOfLine".to_vec(), Object::Bool(eol));
            parms.set(b"EncodedByteAlign".to_vec(), Object::Bool(true));
        }
        doc.set(r, Object::Stream(Stream::from_raw(d, data)));
        extract_images(doc, &[0], 0)
    };
    let mut pictures = vec![vec![vec![32u32, 32]; h as usize]];
    pictures.extend(random_pictures(w, h, 8));
    for (n, runs) in pictures.iter().enumerate() {
        let white = white_of(runs, w, h);
        for k in [0, 1] {
            for (codes, fill, eol) in [
                (false, Fill::RowStart, false),
                (false, Fill::RowStart, true),
                (true, Fill::RowStart, false),
                (true, Fill::RowStart, true),
                (true, Fill::CodeEnd, false),
                (true, Fill::CodeEnd, true),
            ] {
                let out = image_with(&mut doc, k, eol, group_3(runs, codes, k > 0, fill));
                let case = format!("picture {n}, /K {k}, codes {codes}, fill {fill:?}, /EndOfLine {eol}");
                assert!(out.skipped.is_empty(), "{case}: {:?}", out.skipped);
                assert_eq!(exported_white(&out.images[0].data), white, "{case}");
                // A byte short, it is reported, not read the other way into other rows.
                let mut short = group_3(runs, codes, k > 0, fill);
                short.pop();
                let out = image_with(&mut doc, k, eol, short);
                assert!(out.images.is_empty() && out.skipped.len() == 1, "{case}, a byte short: {:?}", out.skipped);
                // At /K 1, codes with none before the first row (the first code and its fill are 2
                // bytes here) are read on bytes: the picture or reported, never another picture.
                if k == 1 && fill == Fill::CodeEnd {
                    let out = image_with(&mut doc, k, eol, group_3(runs, codes, true, fill).split_off(2));
                    assert!(out.images.iter().all(|i| exported_white(&i.data) == white), "{case}, no code first");
                }
            }
        }
    }
    // Group 4 rows on bytes keep their aligned read, /EndOfLine or not: here white rows, each the
    // one code 1 (vertical, no change) and its fill.
    for eol in [false, true] {
        let out = image_with(&mut doc, -1, eol, vec![0x80; h as usize]);
        assert!(out.skipped.is_empty(), "byte-aligned Group 4, /EndOfLine {eol}: {:?}", out.skipped);
        assert!(exported_white(&out.images[0].data).iter().all(|white| *white), "byte-aligned Group 4, /EndOfLine {eol}");
    }

    // A grey picture under the same bits as a soft mask, then as a stencil mask: CCITT against Flate.
    let g4 = pdfcraft_filters::encode_g4(&bits, w, h).unwrap();
    for (key, mask) in [("SMask", grey(1).to_vec()), ("Mask", vec![("ImageMask", Object::Bool(true))])] {
        let mut exported = Vec::new();
        for coded in [true, false] {
            let m = if coded { Stream::from_raw(image(&[&mask[..], &fax(-1)].concat()), g4.clone()) } else { Stream::flate(image(&mask), &bits) };
            let m = doc.add(Object::Stream(m));
            let d = image(&[&grey(8)[..], &[(key, Object::Ref(m))]].concat());
            doc.set(r, Object::Stream(Stream::flate(d, &vec![100u8; (w * h) as usize])));
            exported.push(exported_rgba(&doc));
        }
        assert!(exported[0].1.chunks(4).any(|p| p[3] == 0), "{key}: masked somewhere");
        assert_eq!(exported[0], exported[1], "{key}: CCITT as Flate");
    }

    // A PNG predictor given by reference, for the samples and for a lookup table.
    let predicted = |rows: &[u8], columns: i64| {
        let params = pdfcraft_filters::Params { predictor: 12, colors: 1, bits_per_component: 8, columns, early_change: 1 };
        let mut parms = Dict::new();
        parms.set(b"Predictor".to_vec(), Object::Int(12));
        parms.set(b"Columns".to_vec(), Object::Int(columns));
        (pdfcraft_filters::encode(&pdfcraft_filters::Filter::Flate, &params, rows).unwrap(), parms)
    };
    let shades: Vec<u8> = (0..w * h).map(|i| (i * 7 % 256) as u8).collect();
    let (table, table_parms) = predicted(&[255, 0, 0, 0, 0, 255], 3);
    let indices: Vec<u8> = (0..w * h).map(|i| (i % 3 % 2) as u8).collect();
    let mut exported = Vec::new();
    for by_reference in [false, true] {
        let parms = |doc: &mut Document, p: &Dict| if by_reference { Object::Ref(doc.add(Object::Dict(p.clone()))) } else { Object::Dict(p.clone()) };
        let (samples, sample_parms) = predicted(&shades, w.into());
        let sample_parms = parms(&mut doc, &sample_parms);
        let d = image(&[&grey(8)[..], &[("Filter", Object::name("FlateDecode")), ("DecodeParms", sample_parms)]].concat());
        doc.set(r, Object::Stream(Stream::from_raw(d, samples)));
        let plain = exported_rgba(&doc);

        let mut lookup = Dict::new();
        lookup.set(b"Filter".to_vec(), Object::name("FlateDecode"));
        lookup.set(b"DecodeParms".to_vec(), parms(&mut doc, &table_parms));
        let lookup = doc.add(Object::Stream(Stream::from_raw(lookup, table.clone())));
        let cs = Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), 1.into(), Object::Ref(lookup)]);
        let d = image(&[("BitsPerComponent", Object::Int(8)), ("ColorSpace", cs)]);
        doc.set(r, Object::Stream(Stream::flate(d, &indices)));
        exported.push((plain, exported_rgba(&doc)));
    }
    assert_eq!(exported[0].0.1.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), shades, "the samples, direct");
    assert_eq!(exported[0].1.1.get(..8), Some(&[255, 0, 0, 255, 0, 0, 255, 255][..]), "red, then blue");
    assert_eq!(exported[1], exported[0], "by reference as direct");
}

/// An image whose PNG predictor is given by reference exports as its picture: its `/DecodeParms`
/// dictionary given by reference, as an array's entry, or direct with its numbers by reference. So
/// do an indexed image whose lookup table is a stream with its `/DecodeParms` given by reference,
/// and a JBIG2 image whose `/JBIG2Globals` stream has them so. `Stream::decoded` reads only a
/// direct `/DecodeParms` with direct numbers: the row tags stayed in the samples, and the picture
/// came out shifted.
#[test]
fn images_whose_predictor_is_given_by_reference_export_as_their_picture() {
    // PNG predictor parameters for `columns` one-byte samples a row.
    let parms = |columns: i64| {
        let mut p = Dict::new();
        p.set(b"Predictor".to_vec(), Object::Int(15));
        p.set(b"Colors".to_vec(), Object::Int(1));
        p.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        p.set(b"Columns".to_vec(), Object::Int(columns));
        p
    };
    // Two rows of four grey samples, each behind a PNG "None" row tag.
    let predicted = pdfcraft_filters::encode_flate(&[0, 10, 20, 30, 40, 0, 50, 60, 70, 80]);
    let grey: Vec<u8> = [10u8, 20, 30, 40, 50, 60, 70, 80].iter().flat_map(|v| [*v, *v, *v, 255]).collect();
    for form in ["a reference", "an array of a reference", "numbers by reference"] {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mut d = image_dict(4, 2, "DeviceGray", 8);
            d.set(b"Filter".to_vec(), Object::name("FlateDecode"));
            let decode_parms = match form {
                "numbers by reference" => {
                    let mut p = parms(4);
                    for key in [&b"Predictor"[..], b"Columns"] {
                        let v = p.get(key).cloned().unwrap();
                        p.set(key.to_vec(), Object::Ref(doc.add(v)));
                    }
                    Object::Dict(p)
                }
                "a reference" => Object::Ref(doc.add(Object::Dict(parms(4)))),
                _ => Object::Array(vec![Object::Ref(doc.add(Object::Dict(parms(4))))]),
            };
            d.set(b"DecodeParms".to_vec(), decode_parms);
            Stream::from_raw(d, predicted.clone())
        });
        assert_eq!(exported_rgba(&doc), ("png", grey.clone()), "/DecodeParms as {form}");
    }
    // An indexed image's lookup table, red then blue, as a stream behind a "None" row tag.
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mut t = Dict::new();
        t.set(b"Filter".to_vec(), Object::name("FlateDecode"));
        t.set(b"DecodeParms".to_vec(), Object::Ref(doc.add(Object::Dict(parms(6)))));
        let table = doc.add(Object::Stream(Stream::from_raw(t, pdfcraft_filters::encode_flate(&[0, 255, 0, 0, 0, 0, 255]))));
        let mut d = image_dict(4, 1, "DeviceGray", 8);
        d.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), Object::Int(1), Object::Ref(table)]));
        Stream::from_raw(d, vec![0, 1, 0, 1])
    });
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    assert_eq!(exported_rgba(&doc), ("png", [red, blue, red, blue].concat()), "the lookup table's /DecodeParms by reference");
    // A JBIG2 image whose globals hold one extension segment (ISO/IEC 14492 7.4.14) a decoder
    // ignores, behind a "None" row tag. With the tag left in, the globals can't be read and the
    // image is skipped.
    let segment = [0, 0, 0, 0, 0x3E, 0, 0, 0, 0, 0, 4, 0, 0, 0, 1];
    let bits = [0xF0u8, 0x0F, 0xAA, 0x55];
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mut g = Dict::new();
        g.set(b"Filter".to_vec(), Object::name("FlateDecode"));
        g.set(b"DecodeParms".to_vec(), Object::Ref(doc.add(Object::Dict(parms(segment.len() as i64)))));
        let tagged: Vec<u8> = [0].iter().chain(&segment).copied().collect();
        let globals = doc.add(Object::Stream(Stream::from_raw(g, pdfcraft_filters::encode_flate(&tagged))));
        let mut decode_parms = Dict::new();
        decode_parms.set(b"JBIG2Globals".to_vec(), Object::Ref(globals));
        let mut d = image_dict(16, 2, "DeviceGray", 1);
        d.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
        d.set(b"DecodeParms".to_vec(), Object::Dict(decode_parms));
        Stream::from_raw(d, pdfcraft_filters::encode_jbig2_generic(&bits, 16, 2).unwrap())
    });
    let picture: Vec<u8> = (0..32).flat_map(|i| if bits[i / 8] & (0x80 >> (i % 8)) != 0 { [255, 255, 255, 255] } else { [0, 0, 0, 255] }).collect();
    assert_eq!(exported_rgba(&doc), ("png", picture), "the JBIG2 globals' /DecodeParms by reference");
}

/// An image the optimizer stored as JBIG2 symbols (a symbol dictionary and text regions, rather
/// than one generic region) exports as its picture.
#[test]
fn symbol_coded_jbig2_images_export_as_their_picture() {
    const LETTERS: [[&str; 7]; 3] = [
        ["#####", "#....", "####.", "#....", "#....", "#....", "#####"],
        [".###.", "#...#", "#....", "#....", "#....", "#...#", ".###."],
        ["#...#", "#...#", "#####", "#...#", "#...#", "#...#", "#...#"],
    ];
    let (w, h) = (400usize, 40usize);
    let stride = w.div_ceil(8);
    // 1 samples white, as a grey image's are; the letters' pixels 0.
    let mut bits = vec![0xFFu8; stride * h];
    for (line, top) in [2usize, 12, 22, 32].into_iter().enumerate() {
        for (k, x) in (3..w - 6).step_by(7).enumerate() {
            for (dy, row) in LETTERS[(k + line) % 3].iter().enumerate() {
                for (dx, c) in row.bytes().enumerate() {
                    if c == b'#' {
                        bits[(top + dy) * stride + (x + dx) / 8] &= !(0x80 >> ((x + dx) % 8));
                    }
                }
            }
        }
    }
    let jbig2 = pdfcraft_filters::encode_jbig2(&bits, w as u32, h as u32).unwrap();
    let generic = pdfcraft_filters::encode_jbig2_generic(&bits, w as u32, h as u32).unwrap();
    assert!(jbig2.len() < generic.len(), "symbol coded: {} bytes, generic {}", jbig2.len(), generic.len());
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |_| {
        let mut d = image_dict(w as i64, h as i64, "DeviceGray", 1);
        d.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
        Stream::from_raw(d, jbig2)
    });
    let picture: Vec<u8> = (0..w * h)
        .flat_map(|i| if bits[i / w * stride + i % w / 8] & (0x80 >> (i % w % 8)) != 0 { [255, 255, 255, 255] } else { [0, 0, 0, 255] })
        .collect();
    assert_eq!(exported_rgba(&doc), ("png", picture));
}

/// Export ▸ Images reads JBIG2 images (ISO 32000-2 §7.4.7), JBIG2 black as 0: as the image, and as
/// a stencil `/Mask` of another. Their `/JBIG2Globals` are read, from a dictionary or the one in
/// an array, so globals that can't be read skip the image rather than being ignored. A JBIG2 page
/// of another size than the image (a taller one too: PdfCraft's renderer draws the whole page into
/// the image), refused before it is decoded however large, or data that isn't JBIG2, skips the
/// image.
#[test]
fn jbig2_images_export_as_their_picture() {
    let (w, h) = (203i64, 41i64);
    let stride = 26;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let bits: Vec<u8> = (0..stride * h as usize)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect();
    // The first `rows` rows as RGBA: a 1 sample white, a 0 black.
    let picture = |rows: i64| -> Vec<u8> {
        (0..rows as usize)
            .flat_map(|y| (0..w as usize).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let v = if bits[y * stride + x / 8] & (0x80 >> (x % 8)) != 0 { 255 } else { 0 };
                [v, v, v, 255]
            })
            .collect()
    };
    let jbig2 = pdfcraft_filters::encode_jbig2_generic(&bits, w as u32, h as u32).unwrap();
    // A page whose image is `data` as JBIG2, `width` × `height`. With `globals`, its /DecodeParms
    // (an array when `.1`) name a globals stream; with `mask`, it is the stencil /Mask of a grey
    // image.
    let page = |width: i64, height: i64, data: &[u8], globals: Option<(&[u8], bool)>, mask: bool| {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mut d = image_dict(width, height, "DeviceGray", 1);
            d.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
            if let Some((g, in_array)) = globals {
                let g = doc.add(Object::Stream(Stream::from_raw(Dict::new(), g.to_vec())));
                let mut parms = Dict::new();
                parms.set(b"JBIG2Globals".to_vec(), Object::Ref(g));
                d.set(b"DecodeParms".to_vec(), if in_array { Object::Array(vec![Object::Dict(parms)]) } else { Object::Dict(parms) });
            }
            if !mask {
                return Stream::from_raw(d, data.to_vec());
            }
            d.remove(b"ColorSpace");
            d.set(b"ImageMask".to_vec(), Object::Bool(true));
            let m = doc.add(Object::Stream(Stream::from_raw(d, data.to_vec())));
            let mut image = image_dict(width, height, "DeviceGray", 8);
            image.set(b"Mask".to_vec(), Object::Ref(m));
            Stream::from_raw(image, vec![128; (width * height) as usize])
        });
        doc
    };
    let skipped = |doc: &Document| {
        let out = extract_images(doc, &[0], 0);
        out.images.is_empty() && out.skipped.len() == 1
    };

    assert_eq!(exported_rgba(&page(w, h, &jbig2, None, false)), ("png", picture(h)));
    assert_eq!(exported_rgba(&page(w, h, &jbig2, Some((&[][..], false)), false)).1, picture(h), "empty globals");
    for in_array in [false, true] {
        assert!(skipped(&page(w, h, &jbig2, Some((&b"not JBIG2"[..], in_array)), false)), "unreadable globals, in an array: {in_array}");
    }
    for (width, height, data) in
        [(w + 8, h, &jbig2[..]), (w - 1, h, &jbig2[..]), (w, h + 1, &jbig2[..]), (w, h - 5, &jbig2[..]), (w, h, &b"not JBIG2"[..])]
    {
        assert!(skipped(&page(width, height, data, None, false)), "{width} × {height}, {} bytes", data.len());
    }
    // The same stream with its page information (the first segment's data, after its 11-byte
    // header: width, then height) claiming a 20,000 × 10,000 page, behind an image of 20,000 × 4:
    // the decoder would decode the whole page, so it is refused first.
    let mut large = jbig2.clone();
    large[11..15].copy_from_slice(&20_000u32.to_be_bytes());
    large[15..19].copy_from_slice(&10_000u32.to_be_bytes());
    assert!(skipped(&page(20_000, 4, &large, None, false)), "a page far taller than the image");
    // Refused the same ways as a stencil /Mask, it is left out: the image exports opaque.
    for (width, height, mask) in [(w + 8, h, &jbig2), (20_000, 4, &large)] {
        let rgba = exported_rgba(&page(width, height, mask, None, true)).1;
        assert_eq!(rgba.len() as i64, width * height * 4, "a {width}-wide mask");
        assert!(alphas(&rgba).iter().all(|a| *a == 255), "a refused {width}-wide mask is left out");
    }
    // Damaged data never panics.
    for end in [0, 1, 10, 20, 30, jbig2.len() / 2] {
        let _ = extract_images(&page(w, h, &jbig2[..end], None, false), &[0], 0);
    }

    // As a stencil /Mask, its 1 samples (JBIG2 white) hide the image.
    let alpha: Vec<u8> = picture(h).as_chunks::<4>().0.iter().map(|p| 255 - p[0]).collect();
    assert_eq!(alphas(&exported_rgba(&page(w, h, &jbig2, None, true)).1), alpha);
}

/// A JBIG2 image behind another filter (ASCIIHexDecode) exports as its picture, as a fax image does,
/// with the `/JBIG2Globals` at its own place in a `/DecodeParms` array: globals that can't be read
/// there skip the image, and ones at the other filter's place aren't the image's.
#[test]
fn jbig2_images_behind_another_filter_export_as_their_picture() {
    let bits = [0xF0u8, 0x0F, 0xAA, 0x55];
    let jbig2 = pdfcraft_filters::encode_jbig2_generic(&bits, 16, 2).unwrap();
    let hex: Vec<u8> = jbig2.iter().flat_map(|b| format!("{b:02x}").into_bytes()).chain(*b">").collect();
    let picture: Vec<u8> = (0..32).flat_map(|i| if bits[i / 8] & (0x80 >> (i % 8)) != 0 { [255; 4] } else { [0, 0, 0, 255] }).collect();
    // With unreadable globals at place `at` of its /DecodeParms.
    let page = |at: Option<usize>| {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mut d = image_dict(16, 2, "DeviceGray", 1);
            d.set(b"Filter".to_vec(), Object::Array(vec![Object::name("ASCIIHexDecode"), Object::name("JBIG2Decode")]));
            if let Some(at) = at {
                let mut parms = Dict::new();
                parms.set(b"JBIG2Globals".to_vec(), Object::Ref(doc.add(Object::Stream(Stream::from_raw(Dict::new(), b"not JBIG2".to_vec())))));
                let mut entries = vec![Object::Null, Object::Null];
                entries[at] = Object::Dict(parms);
                d.set(b"DecodeParms".to_vec(), Object::Array(entries));
            }
            Stream::from_raw(d, hex.clone())
        });
        doc
    };
    assert_eq!(exported_rgba(&page(None)), ("png", picture.clone()));
    assert_eq!(exported_rgba(&page(Some(0))).1, picture, "globals at ASCIIHexDecode's place");
    let out = extract_images(&page(Some(1)), &[0], 0);
    assert!(out.images.is_empty() && out.skipped.len() == 1, "unreadable globals at its own place");
}

/// A JBIG2 image's `/JBIG2Globals` are decoded before its JBIG2 page's size is known, so they have
/// a limit of their own, 32 MiB, far below the 1 GiB of any stream: globals that Flate-decode to
/// one byte more skip the image, with the limit in the reason, though they take a few kilobytes
/// in the file. Globals of exactly the limit are read, and the limit is the same through an
/// indirect `/DecodeParms`, in an array or not.
#[test]
fn jbig2_globals_are_decoded_within_a_limit_of_their_own() {
    const LIMIT: usize = pdfcraft_cos::MAX_JBIG2_GLOBALS;
    assert_eq!(LIMIT, 32 << 20);
    let bits = [0xF0u8, 0x0F, 0xAA, 0x55];
    let jbig2 = pdfcraft_filters::encode_jbig2_generic(&bits, 16, 2).unwrap();
    let picture: Vec<u8> = (0..32).flat_map(|i| if bits[i / 8] & (0x80 >> (i % 8)) != 0 { [255; 4] } else { [0, 0, 0, 255] }).collect();
    // Globals of `len` bytes, Flate-encoded: one extension segment (ISO/IEC 14492 7.4.14), which a
    // decoder skips; its 11-byte header gives the length of the data after it.
    let globals = |len: usize| {
        let mut g = vec![0, 0, 0, 0, 0x3E, 0, 0];
        g.extend_from_slice(&u32::try_from(len - 11).unwrap().to_be_bytes());
        g.extend_from_slice(&[0, 0, 0, 1]);
        g.resize(len, 0);
        pdfcraft_filters::encode_flate(&g)
    };
    // The image, its /DecodeParms naming `flated` as its globals: direct (0), by reference (1), or
    // by reference in an array (2).
    let page = |flated: &[u8], form: usize| {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mut g = Dict::new();
            g.set(b"Filter".to_vec(), Object::name("FlateDecode"));
            let g = doc.add(Object::Stream(Stream::from_raw(g, flated.to_vec())));
            let mut parms = Dict::new();
            parms.set(b"JBIG2Globals".to_vec(), Object::Ref(g));
            let parms = match form {
                0 => Object::Dict(parms),
                1 => Object::Ref(doc.add(Object::Dict(parms))),
                _ => Object::Array(vec![Object::Ref(doc.add(Object::Dict(parms)))]),
            };
            let mut d = image_dict(16, 2, "DeviceGray", 1);
            d.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
            d.set(b"DecodeParms".to_vec(), parms);
            Stream::from_raw(d, jbig2.clone())
        });
        doc
    };

    let (small, full, over) = (globals(15), globals(LIMIT), globals(LIMIT + 1));
    assert!(over.len() < 64 << 10, "the oversized globals take {} bytes in the file", over.len());
    assert_eq!(exported_rgba(&page(&full, 0)).1, picture, "globals of exactly the limit");
    for form in 0..3 {
        assert_eq!(exported_rgba(&page(&small, form)).1, picture, "small globals, form {form}");
        let out = extract_images(&page(&over, form), &[0], 0);
        assert!(out.images.is_empty(), "globals over the limit, form {form}");
        let why = &out.skipped.first().expect("the image is skipped").2;
        assert!(why.contains("the JBIG2 globals can't be read") && why.contains(&format!("limit of {LIMIT} bytes")), "{why}");
    }
}

#[test]
fn image_export_resolves_indirect_subtype_dimensions_bpc_and_filters() {
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let subtype_leaf = doc.add(Object::name("Image"));
        let subtype = doc.add(Object::Ref(subtype_leaf));
        let width = doc.add(Object::Int(4));
        let height = doc.add(Object::Int(2));
        let bpc = doc.add(Object::Int(8));
        let dct_leaf = doc.add(Object::name("DCTDecode"));
        let dct = doc.add(Object::Ref(dct_leaf));
        let filter = doc.add(Object::Array(vec![Object::Ref(dct)]));
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::Ref(subtype));
        d.set(b"Width".to_vec(), Object::Ref(width));
        d.set(b"Height".to_vec(), Object::Ref(height));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        d.set(b"BitsPerComponent".to_vec(), Object::Ref(bpc));
        d.set(b"Filter".to_vec(), Object::Ref(filter));
        Stream::from_raw(d, real_jpeg())
    });
    let doc = reopen(&doc);
    let out = extract_images(&doc, &[0], 0);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(out.images.len(), 1);
    assert_eq!((out.images[0].extension, out.images[0].width, out.images[0].height), ("jpg", 4, 2));
    assert_eq!(out.images[0].data, real_jpeg());
    let (ext, bytes) = image_file(&doc, out.images[0].object).unwrap();
    assert_eq!((ext, bytes), ("jpg", real_jpeg()));

    // A Flate lossless image and its /SMask with indirect /Filter references decode cleanly.
    let mut flate_doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut flate_doc, |doc| {
        let flate = doc.add(Object::name("FlateDecode"));
        let mut md = Dict::new();
        md.set(b"Type".to_vec(), Object::name("XObject"));
        md.set(b"Subtype".to_vec(), Object::name("Image"));
        md.set(b"Width".to_vec(), Object::Int(2));
        md.set(b"Height".to_vec(), Object::Int(1));
        md.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        md.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        let mut ms = Stream::flate(md, &[64, 192]);
        ms.dict.set(b"Filter".to_vec(), Object::Ref(flate));
        let mask_ref = doc.add(Object::Stream(ms));

        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(2));
        d.set(b"Height".to_vec(), Object::Int(1));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"SMask".to_vec(), Object::Ref(mask_ref));
        let mut s = Stream::flate(d, &[255, 0, 0, 0, 255, 0]);
        s.dict.set(b"Filter".to_vec(), Object::Array(vec![Object::Ref(flate)]));
        s
    });
    let flate_doc = reopen(&flate_doc);
    let flate_out = extract_images(&flate_doc, &[0], 0);
    assert!(flate_out.skipped.is_empty(), "{:?}", flate_out.skipped);
    let decoded = craft_image_codecs::decode(&flate_out.images[0].data).unwrap().to_rgba8();
    assert_eq!(&decoded[..8], &[255, 0, 0, 64, 0, 255, 0, 192]);

    // An unresolved reference inside a /Filter array is rejected rather than ignored.
    let mut bad_filter_doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut bad_filter_doc, |doc| {
        let dct = doc.add(Object::name("DCTDecode"));
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(4));
        d.set(b"Height".to_vec(), Object::Int(2));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"Filter".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(999, 0)), Object::Ref(dct)]));
        Stream::from_raw(d, real_jpeg())
    });
    let bad_filter_out = extract_images(&bad_filter_doc, &[0], 0);
    assert!(bad_filter_out.images.is_empty());
    assert_eq!(bad_filter_out.skipped.len(), 1);

    // Flate-wrapped JPEGs with indirect filters or indirect filter arrays unwrap to valid JPEGs.
    for mode in 0..3 {
        let mut flate_jpg = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut flate_jpg, |doc| {
            let flate = doc.add(Object::name("FlateDecode"));
            let dct = doc.add(Object::name("DCTDecode"));
            let filter = match mode {
                0 => Object::Array(vec![Object::Ref(flate), Object::name("DCTDecode")]),
                1 => Object::Array(vec![Object::name("FlateDecode"), Object::Ref(dct)]),
                _ => {
                    let arr = doc.add(Object::Array(vec![Object::Ref(flate), Object::Ref(dct)]));
                    Object::Ref(arr)
                }
            };
            let mut d = Dict::new();
            d.set(b"Type".to_vec(), Object::name("XObject"));
            d.set(b"Subtype".to_vec(), Object::name("Image"));
            d.set(b"Width".to_vec(), Object::Int(4));
            d.set(b"Height".to_vec(), Object::Int(2));
            d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
            let mut s = Stream::flate(d, &real_jpeg());
            s.dict.set(b"Filter".to_vec(), filter);
            s
        });
        let flate_jpg = reopen(&flate_jpg);
        let out = extract_images(&flate_jpg, &[0], 0);
        assert!(out.skipped.is_empty(), "mode {mode}: {:?}", out.skipped);
        assert_eq!(out.images.len(), 1, "mode {mode}");
        assert_eq!(out.images[0].extension, "jpg", "mode {mode}");
        assert_eq!(out.images[0].data, real_jpeg(), "mode {mode}: expected raw JPEG bytes");
    }

    // Indexed image whose lookup table stream uses an indirect /Filter exports cleanly.
    let mut idx_doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut idx_doc, |doc| {
        let flate = doc.add(Object::name("FlateDecode"));
        let mut lut = Stream::flate(Dict::new(), &[10, 20, 30, 40, 50, 60]);
        lut.dict.set(b"Filter".to_vec(), Object::Ref(flate));
        let lut_ref = doc.add(Object::Stream(lut));

        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(2));
        d.set(b"Height".to_vec(), Object::Int(1));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), Object::Int(1), Object::Ref(lut_ref)]));
        Stream::from_raw(d, vec![0, 1])
    });
    let idx_doc = reopen(&idx_doc);
    let idx_out = extract_images(&idx_doc, &[0], 0);
    assert!(idx_out.skipped.is_empty(), "{:?}", idx_out.skipped);
    assert_eq!(idx_out.images.len(), 1);
    let decoded_idx = craft_image_codecs::decode(&idx_out.images[0].data).unwrap().to_rgba8();
    assert_eq!(&decoded_idx[..8], &[10, 20, 30, 255, 40, 50, 60, 255]);

    // Deep (> 32-hop) indirect chain on /Mask terminates immediately under doc.resolve's hop cap.
    let mut deep_doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut deep_doc, |doc| {
        let mut tail = doc.add(Object::Array(vec![Object::Int(0), Object::Int(0)]));
        for _ in 0..45 {
            tail = doc.add(Object::Ref(tail));
        }
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(1));
        d.set(b"Height".to_vec(), Object::Int(1));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"Mask".to_vec(), Object::Ref(tail));
        Stream::from_raw(d, vec![128])
    });
    let deep_doc = reopen(&deep_doc);
    let deep_out = extract_images(&deep_doc, &[0], 0);
    assert_eq!(deep_out.images.len(), 1);
}

/// One allowance for all the images of an export: an image past it is left out, saying so.
#[test]
fn jbig2_images_past_the_exports_allowance_are_left_out_with_the_reason() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};
    let mut dict = Dict::new();
    dict.set(b"Subtype".to_vec(), Object::name("Image"));
    dict.set(b"Width".to_vec(), Object::Int(16));
    dict.set(b"Height".to_vec(), Object::Int(2));
    dict.set(b"BitsPerComponent".to_vec(), Object::Int(1));
    dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    dict.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
    let image = Stream::from_raw(dict, pdfcraft_filters::encode_jbig2_generic(&[0xFF; 4], 16, 2).unwrap());
    let mut cost = ImageBudget::with_work(u64::MAX);
    cost.decode(&Document::new_empty(), &image, 1 << 20).unwrap();
    let cost = u64::MAX - cost.work_left();

    let pdf = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF".to_vec();
    let mut doc = Document::open(std::sync::Arc::new(pdf)).unwrap();
    let (a, b) = (doc.add(Object::Stream(image.clone())), doc.add(Object::Stream(image)));
    let mut xobjects = Dict::new();
    xobjects.set(b"A".to_vec(), Object::Ref(a));
    xobjects.set(b"B".to_vec(), Object::Ref(b));
    let mut resources = Dict::new();
    resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
    let page = pdfcraft_model::pages(&doc).swap_remove(0).obj;
    doc.update_dict(page, |p| p.set(b"Resources".to_vec(), Object::Dict(resources))).unwrap();

    let export = crate::extract::extract_images_within(&doc, &[0], 1, &mut ImageBudget::with_work(cost), usize::MAX);
    assert_eq!(export.images.len(), 1);
    assert_eq!(export.skipped.len(), 1);
    assert!(export.skipped[0].2.contains("more image decoding than"), "{:?}", export.skipped);
    // What an export holds is bounded too: the files are all in memory until it ends.
    let export = crate::extract::extract_images_within(&doc, &[0], 1, &mut ImageBudget::with_work(u64::MAX), 1);
    assert_eq!(export.images.len(), 1, "the first goes past it");
    assert_eq!(export.skipped.len(), 1);
    assert!(export.skipped[0].2.contains("than one export can hold"), "{:?}", export.skipped);
    // A file of many images shares one allowance too, image by image.
    let mut budget = ImageBudget::with_work(cost);
    assert!(crate::extract::image_file_within(&doc, a, &mut budget).is_ok());
    assert!(crate::extract::image_file_within(&doc, b, &mut budget).is_err());
}

/// An image that isn't JBIG2 shares the allowance too: a file of filter bombs would hold an export
/// as long as one of JBIG2. What isn't decoded here, a JPEG, is still exported.
#[test]
fn flate_images_past_the_exports_allowance_are_left_out_with_the_reason() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};
    let image = |filter: &str, raw: Vec<u8>| {
        let mut dict = Dict::new();
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(2));
        dict.set(b"Height".to_vec(), Object::Int(2));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        dict.set(b"Filter".to_vec(), Object::name(filter));
        Stream::from_raw(dict, raw)
    };
    let flate = image("FlateDecode", pdfcraft_filters::encode_flate(&[0x80; 4]));
    let mut cost = ImageBudget::with_work(u64::MAX);
    cost.decode(&Document::new_empty(), &flate, 1 << 20).unwrap();
    let cost = u64::MAX - cost.work_left();

    let mut doc = Document::new_empty();
    let (a, b) = (doc.add(Object::Stream(flate.clone())), doc.add(Object::Stream(flate)));
    let mut budget = ImageBudget::with_work(cost);
    assert!(crate::extract::image_file_within(&doc, a, &mut budget).is_ok());
    let refused = crate::extract::image_file_within(&doc, b, &mut budget).unwrap_err();
    assert!(refused.contains("more image decoding than"), "{refused}");
    assert_eq!(budget.refused(), 1);

    let jpeg_img = craft_image_codecs::Image::from_u8(2, 2, craft_image_codecs::ChannelLayout::Rgb, vec![9; 2 * 2 * 3]).unwrap();
    let bytes = craft_image_codecs::encode(&jpeg_img, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let jpeg = doc.add(Object::Stream(image("DCTDecode", bytes)));
    assert!(crate::extract::image_file_within(&doc, jpeg, &mut budget).is_ok(), "nothing charged");
    assert_eq!(budget.refused(), 1);
}

/// An indexed image's lookup table, given as a stream, is read within the export's allowance as
/// the image's samples are: each image reads it again, and its filters can do work that makes
/// nothing (Flate over empty blocks). Past the allowance the image is left out with the reason.
#[test]
fn a_lookup_table_is_read_within_the_exports_allowance() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, PdfString, Stream};
    let table = [255, 0, 0, 0, 0, 255];
    let lookup = Stream::flate(Dict::new(), &table);
    let exported = |as_stream: bool, work: u64| {
        let mut doc = Document::new_empty();
        let table = if as_stream { Object::Ref(doc.add(Object::Stream(lookup.clone()))) } else { Object::String(PdfString::literal(table.to_vec())) };
        let mut dict = Dict::new();
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(2));
        dict.set(b"Height".to_vec(), Object::Int(1));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        dict.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), Object::Int(1), table]));
        let image = doc.add(Object::Stream(Stream::flate(dict, &[0, 1])));
        let mut budget = ImageBudget::with_work(work);
        let file = crate::extract::image_file_within(&doc, image, &mut budget);
        (file, work - budget.work_left(), budget.refused())
    };
    let (direct, image_alone, _) = exported(false, u64::MAX);
    let (streamed, both, _) = exported(true, u64::MAX);
    assert_eq!(streamed.unwrap(), direct.unwrap(), "the same picture");
    let read = (lookup.raw.len() + table.len()) as u64 + pdfcraft_filters::FLATE_READ_WORK * lookup.raw.len() as u64;
    assert_eq!(both, image_alone + read, "the table is paid for as it is read");
    let (refused, _, count) = exported(true, image_alone);
    assert!(refused.unwrap_err().contains("more image decoding than"));
    assert_eq!(count, 1);
}

/// A JPEG's colour space is read once for an export, its lookup table paid for once: whether it is
/// CMYK (a negative as is) and what its samples are both come from that reading. An indexed JPEG
/// isn't valid, and is written as it is, but its soft mask makes it go on past the first. With the
/// mask, a table the allowance can't pay for leaves the image out, with the reason.
#[test]
fn a_jpegs_lookup_table_is_paid_for_once() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, PdfString, Stream};
    let table = [255, 0, 0, 0, 0, 255];
    let lookup = Stream::flate(Dict::new(), &table);
    let jpeg = craft_image_codecs::encode(
        &craft_image_codecs::Image::from_u8(2, 1, craft_image_codecs::ChannelLayout::Gray, vec![1, 1]).unwrap(),
        craft_image_codecs::Format::Jpeg,
        &craft_image_codecs::EncodeOptions::default(),
    )
    .unwrap();
    // `given`: None leaves the colour space out, Some(true) gives the table as a stream.
    let exported = |given: Option<bool>, work: u64| {
        let mut doc = Document::new_empty();
        let table = given.map(|as_stream| {
            if as_stream { Object::Ref(doc.add(Object::Stream(lookup.clone()))) } else { Object::String(PdfString::literal(table.to_vec())) }
        });
        let mut mask = Dict::new();
        for (k, v) in
            [("Subtype", Object::name("Image")), ("Width", Object::Int(2)), ("Height", Object::Int(1)), ("BitsPerComponent", Object::Int(8))]
        {
            mask.set(k.as_bytes().to_vec(), v);
        }
        mask.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        let mask = doc.add(Object::Stream(Stream::flate(mask, &[255, 128])));
        let mut dict = Dict::new();
        for (k, v) in
            [("Subtype", Object::name("Image")), ("Width", Object::Int(2)), ("Height", Object::Int(1)), ("BitsPerComponent", Object::Int(8))]
        {
            dict.set(k.as_bytes().to_vec(), v);
        }
        if let Some(table) = table {
            dict.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), Object::Int(1), table]));
        }
        dict.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        dict.set(b"SMask".to_vec(), Object::Ref(mask));
        let image = doc.add(Object::Stream(Stream::from_raw(dict, jpeg.clone())));
        let mut budget = ImageBudget::with_work(work);
        let file = crate::extract::image_file_within(&doc, image, &mut budget);
        (file, work - budget.work_left(), budget.refused())
    };
    let (direct, direct_cost, _) = exported(Some(false), u64::MAX);
    let (streamed, streamed_cost, _) = exported(Some(true), u64::MAX);
    assert_eq!(direct, Ok(("jpg", jpeg.clone())), "written as it is");
    assert_eq!(streamed, direct);
    let read = (lookup.raw.len() + table.len()) as u64 + pdfcraft_filters::FLATE_READ_WORK * lookup.raw.len() as u64;
    assert_eq!(streamed_cost, direct_cost + read, "one reading of the table");

    // Without a colour space nothing is read after the soft mask, so this is what the mask costs.
    let (none, mask, _) = exported(None, u64::MAX);
    assert_eq!(none.unwrap_err(), "the image has no colour space");
    // Read first, the table would be refused a step short of the mask too, and the mask after it.
    assert!(read >= mask, "the table costs at least what the mask does");
    assert_eq!(exported(Some(true), mask - 1).2, 1, "the mask is read first, and refused alone");
    let (refused, _, count) = exported(Some(true), mask + read - 1);
    let refused = refused.unwrap_err();
    assert!(refused.contains("more image decoding than"), "{refused}");
    assert_eq!(count, 1, "refused at the table, and nothing after it asks to be paid for");
}

/// A JPEG is written as it is, at no cost, unless something means decoding it, here a mask: that
/// pays for its samples, and past the allowance the image goes, with the reason, as it would come out without
/// its transparency otherwise.
#[test]
fn a_jpeg_that_has_to_be_decoded_shares_the_allowance() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};
    let jpeg = craft_image_codecs::encode(
        &craft_image_codecs::Image::from_u8(4, 4, craft_image_codecs::ChannelLayout::Rgb, vec![9; 4 * 4 * 3]).unwrap(),
        craft_image_codecs::Format::Jpeg,
        &craft_image_codecs::EncodeOptions::default(),
    )
    .unwrap();
    let image_dict = |extra: Option<(&[u8], Object)>| {
        let mut d = Dict::new();
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(4));
        d.set(b"Height".to_vec(), Object::Int(4));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        if let Some((key, value)) = extra {
            d.set(key.to_vec(), value);
        }
        d
    };
    let mut doc = Document::new_empty();
    let mut mask = Dict::new();
    mask.set(b"Subtype".to_vec(), Object::name("Image"));
    mask.set(b"Width".to_vec(), Object::Int(4));
    mask.set(b"Height".to_vec(), Object::Int(4));
    mask.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    mask.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    let mask = doc.add(Object::Stream(Stream::from_raw(mask, vec![0x80; 16])));
    let doc_jpeg_len = jpeg.len();
    let masked = doc.add(Object::Stream(Stream::from_raw(image_dict(Some((b"SMask", Object::Ref(mask)))), jpeg.clone())));
    let plain = doc.add(Object::Stream(Stream::from_raw(image_dict(None), jpeg)));

    let mut budget = ImageBudget::with_work(0);
    assert!(crate::extract::image_file_within(&doc, plain, &mut budget).is_ok(), "written as it is");
    assert_eq!(budget.refused(), 0);
    let mut budget = ImageBudget::with_work(u64::MAX);
    assert!(crate::extract::image_file_within(&doc, masked, &mut budget).is_ok());
    let cost = u64::MAX - budget.work_left();
    let read = 4 * doc_jpeg_len as u64;
    assert_eq!(cost, 16 + 16 + 2 * 4 * 4 * 3 + read, "the mask's bytes and pixels, the JPEG's samples twice and its reading");
    let mut budget = ImageBudget::with_work(cost - 1);
    let refused = crate::extract::image_file_within(&doc, masked, &mut budget).unwrap_err();
    assert!(refused.contains("more image decoding than"), "{refused}");
    assert_eq!(budget.refused(), 1);
}

/// A JPEG that is itself a mask pays for its samples, each time an image reads it: images can
/// share one, and only the images are ever seen once.
#[test]
fn a_jpeg_mask_pays_for_its_samples() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};
    let jpeg = craft_image_codecs::encode(
        &craft_image_codecs::Image::from_u8(4, 4, craft_image_codecs::ChannelLayout::Gray, vec![90; 4 * 4]).unwrap(),
        craft_image_codecs::Format::Jpeg,
        &craft_image_codecs::EncodeOptions::default(),
    )
    .unwrap();
    let mut mask = Dict::new();
    mask.set(b"Subtype".to_vec(), Object::name("Image"));
    mask.set(b"Width".to_vec(), Object::Int(4));
    mask.set(b"Height".to_vec(), Object::Int(4));
    mask.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    mask.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    mask.set(b"Filter".to_vec(), Object::name("DCTDecode"));
    let mut doc = Document::new_empty();
    let read = 4 * jpeg.len() as u64;
    let mask = doc.add(Object::Stream(Stream::from_raw(mask, jpeg)));
    let mut image = Dict::new();
    image.set(b"Subtype".to_vec(), Object::name("Image"));
    image.set(b"Width".to_vec(), Object::Int(1));
    image.set(b"Height".to_vec(), Object::Int(1));
    image.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    image.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    image.set(b"SMask".to_vec(), Object::Ref(mask));
    let image = doc.add(Object::Stream(Stream::from_raw(image, vec![0x80])));
    let mut budget = ImageBudget::with_work(u64::MAX);
    assert!(crate::extract::image_file_within(&doc, image, &mut budget).is_ok());
    assert_eq!(u64::MAX - budget.work_left(), 2 * 4 * 4 + read + 2, "its samples twice, its reading, and the image's byte and pixel");
    // Just short of what the mask costs: it isn't decoded, and takes the image with it.
    let mut budget = ImageBudget::with_work(2 * 4 * 4 + read - 1);
    let refused = crate::extract::image_file_within(&doc, image, &mut budget).unwrap_err();
    assert!(refused.contains("more image decoding than"), "{refused}");
    assert_eq!((budget.work_left(), budget.refused()), (0, 1));
}

/// What decoding a JPEG takes goes by its header, so that is what has to agree with the
/// dictionary before it is decoded: one image of a pixel can hold a page of 500 megapixels. The
/// file comes out as it is either way, so what shows is whether it was decoded.
#[test]
fn a_jpeg_larger_than_its_dictionary_says_isnt_decoded() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};
    let jpeg = craft_image_codecs::encode(
        &craft_image_codecs::Image::from_u8(4, 4, craft_image_codecs::ChannelLayout::Rgb, vec![9; 4 * 4 * 3]).unwrap(),
        craft_image_codecs::Format::Jpeg,
        &craft_image_codecs::EncodeOptions::default(),
    )
    .unwrap();
    // A colour key means decoding it, to find the pixels it hides.
    let keyed = |side: i64| {
        let mut d = Dict::new();
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(side));
        d.set(b"Height".to_vec(), Object::Int(side));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        d.set(b"Mask".to_vec(), Object::Array(vec![Object::Int(0); 6]));
        Stream::from_raw(d, jpeg.clone())
    };
    let decodes = |doc: &Document, image: pdfcraft_cos::ObjRef| {
        crate::extract::JPEGS_DECODED.with(|n| n.set(0));
        assert!(crate::extract::image_file_within(doc, image, &mut ImageBudget::with_work(u64::MAX)).is_ok());
        crate::extract::JPEGS_DECODED.with(std::cell::Cell::get)
    };
    let mut doc = Document::new_empty();
    let (honest, lying) = (doc.add(Object::Stream(keyed(4))), doc.add(Object::Stream(keyed(1))));
    assert_eq!(decodes(&doc, honest), 1);
    assert_eq!(decodes(&doc, lying), 0);
    // The same as a mask: read as none, without being decoded.
    let mut mask = keyed(1);
    mask.dict.remove(b"Mask");
    let mask = doc.add(Object::Stream(mask));
    let mut image = Dict::new();
    image.set(b"Subtype".to_vec(), Object::name("Image"));
    image.set(b"Width".to_vec(), Object::Int(1));
    image.set(b"Height".to_vec(), Object::Int(1));
    image.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    image.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    image.set(b"SMask".to_vec(), Object::Ref(mask));
    let image = doc.add(Object::Stream(Stream::from_raw(image, vec![0x80])));
    assert_eq!(decodes(&doc, image), 0);
    // Reading the header to find that out is paid for: a mask can be mostly tables, shared by
    // every image of a file, and with nothing left it isn't read.
    let mut budget = ImageBudget::with_work(u64::MAX);
    assert!(crate::extract::image_file_within(&doc, image, &mut budget).is_ok());
    assert_eq!(u64::MAX - budget.work_left(), 2 + 4 * jpeg.len() as u64 + 2, "its one declared sample twice, its bytes, the image's byte and pixel");
    let mut budget = ImageBudget::with_work(0);
    assert!(crate::extract::image_file_within(&doc, image, &mut budget).is_err());
    assert_eq!(budget.refused(), 1, "the image goes, with its mask unread");
}

/// A mask past the allowance can't be left out as an unreadable one is, or the image comes out
/// opaque, showing what the mask hides: the image goes, with the reason.
#[test]
fn an_image_whose_jbig2_mask_is_past_the_allowance_is_left_out() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};
    let mut mask = Dict::new();
    mask.set(b"Subtype".to_vec(), Object::name("Image"));
    mask.set(b"Width".to_vec(), Object::Int(16));
    mask.set(b"Height".to_vec(), Object::Int(2));
    mask.set(b"BitsPerComponent".to_vec(), Object::Int(1));
    mask.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    mask.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
    let mut doc = Document::new_empty();
    let mask = doc.add(Object::Stream(Stream::from_raw(mask, pdfcraft_filters::encode_jbig2_generic(&[0xFF; 4], 16, 2).unwrap())));
    // A JPEG, read for nothing until its mask is, so only the mask can be what stops it.
    let jpeg = craft_image_codecs::encode(
        &craft_image_codecs::Image::from_u8(1, 1, craft_image_codecs::ChannelLayout::Rgb, vec![9, 9, 9]).unwrap(),
        craft_image_codecs::Format::Jpeg,
        &craft_image_codecs::EncodeOptions::default(),
    )
    .unwrap();
    let mut image = Dict::new();
    image.set(b"Subtype".to_vec(), Object::name("Image"));
    image.set(b"Width".to_vec(), Object::Int(1));
    image.set(b"Height".to_vec(), Object::Int(1));
    image.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    image.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
    image.set(b"Filter".to_vec(), Object::name("DCTDecode"));
    image.set(b"SMask".to_vec(), Object::Ref(mask));
    let image = doc.add(Object::Stream(Stream::from_raw(image, jpeg)));
    assert!(crate::extract::image_file_within(&doc, image, &mut ImageBudget::with_work(u64::MAX)).is_ok());
    let refused = crate::extract::image_file_within(&doc, image, &mut ImageBudget::with_work(0)).unwrap_err();
    assert!(refused.contains("more image decoding than"), "{refused}");
}

/// A large honest file keeps its images: what an export may hold grows with the file past the fixed
/// part, and a file too long to double doesn't wrap round to nothing.
#[test]
fn an_export_may_hold_twice_a_large_file() {
    let fixed = crate::extract::export_bytes(0);
    assert_eq!(fixed, 2 << 30);
    assert_eq!(crate::extract::export_bytes(fixed / 2), fixed);
    assert_eq!(crate::extract::export_bytes(fixed / 2 + 1), fixed + 2);
    assert_eq!(crate::extract::export_bytes(usize::MAX), usize::MAX);
}

/// `/Decode` says which way round a stencil mask is, and its numbers can be given by reference. Read
/// as absent, they gave the wrong answer, so the file came out a negative of what the page draws.
#[test]
fn a_stencil_masks_decode_array_can_hold_references() {
    use pdfcraft_cos::Document;
    let export = |decode: &str| {
        let pdf = format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /Im 4 0 R >> >> >> endobj\n\
             4 0 obj << /Subtype /Image /ImageMask true /Width 8 /Height 1 /BitsPerComponent 1 /Decode {decode} /Filter /ASCIIHexDecode /Length 3 >> stream\nF0>\nendstream endobj\n\
             5 0 obj 1 endobj\n6 0 obj 0 endobj\n7 0 obj 7 0 R endobj\n8 0 obj 9 0 R endobj\n9 0 obj 8 0 R endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF"
        );
        let doc = Document::open(std::sync::Arc::new(pdf.into_bytes())).unwrap();
        let mut export = crate::extract::extract_images(&doc, &[0], 1);
        assert_eq!(export.images.len(), 1, "{decode}: {:?}", export.skipped);
        export.images.remove(0).data
    };
    let (inverted, identity) = (export("[1 0]"), export("[0 1]"));
    assert_ne!(inverted, identity, "the two ways round differ");
    for decode in ["[5 0 R 0]", "[1 6 0 R]", "[5 0 R 6 0 R]"] {
        assert_eq!(export(decode), inverted, "{decode}");
    }
    for decode in ["[0 5 0 R]", "[6 0 R 1]", "[6 0 R 5 0 R]"] {
        assert_eq!(export(decode), identity, "{decode}");
    }
    // A reference that only leads back to itself holds no number, and an end that is missing or isn't
    // a number leaves the default mapping, whichever end it is.
    for decode in ["[7 0 R 0]", "[1 7 0 R]", "[8 0 R 0]", "[1 8 0 R]", "[7 0 R 8 0 R]", "[1]", "[1 /Name]", "[/Name 0]"] {
        assert_eq!(export(decode), identity, "{decode}");
    }
    // Equal ends aren't the two ways round either, and a number too long to hold reads as infinite.
    assert_eq!(export("[1 1]"), identity);
    assert_eq!(export(&format!("[{} 0]", "9".repeat(400))), identity);
}

/// A chain longer than any decoder takes is refused before its `/DecodeParms` are read: entries
/// that all name one large dictionary would otherwise be copied once for each filter.
#[test]
fn a_filter_chain_longer_than_any_decoder_takes_is_refused_before_its_parameters_are_read() {
    use pdfcraft_cos::{Dict, Document, Object, Stream};
    let mut doc = Document::new_empty();
    let mut big = Dict::new();
    for i in 0..2_000 {
        big.set(format!("Key{i}").into_bytes(), Object::Int(i));
    }
    let big = doc.add(Object::Dict(big));
    let image = |n: usize| {
        let mut d = Dict::new();
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(1));
        d.set(b"Height".to_vec(), Object::Int(1));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        d.set(b"Filter".to_vec(), Object::Array(vec![Object::name("FlateDecode"); n]));
        d.set(b"DecodeParms".to_vec(), Object::Array(vec![Object::Ref(big); n]));
        Stream::from_raw(d, pdfcraft_filters::encode_flate(&[0x80]))
    };
    let long = doc.add(Object::Stream(image(pdfcraft_filters::MAX_CHAIN + 1)));
    assert!(crate::image_file(&doc, long).is_err());
    let huge = doc.add(Object::Stream(image(4_000)));
    assert!(crate::image_file(&doc, huge).is_err());
}

/// A mask of other proportions than its image is scaled to it, however far apart they are: the
/// first two shapes asked for 160 GB on the way, in a file of a kilobyte, and that aborted the
/// process. The third would ask for 10 GB if it went across first, which is why the way round
/// depends on the shapes. The value comes through, and masks of ordinary proportions, of the
/// image's size and larger than it, are scaled as they always were.
#[test]
fn a_mask_of_other_proportions_than_its_image_is_scaled_without_the_memory_of_both() {
    use pdfcraft_cos::{Dict, Document, Object, Stream};
    let gray = |w: i64, h: i64, data: &[u8]| {
        let mut d = Dict::new();
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(w));
        d.set(b"Height".to_vec(), Object::Int(h));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        d.set(b"Filter".to_vec(), Object::name("FlateDecode"));
        Stream::from_raw(d, pdfcraft_filters::encode_flate(data))
    };
    let shapes = [
        (100_000usize, 1usize, 1usize, 100_000usize),
        (100_000, 64, 64, 100_000),
        (1, 100_000, 100_000, 1),
        (64, 1, 1, 64),
        (3, 2, 6, 4),
        (3, 2, 3, 2),
        (6, 4, 3, 2),
    ];
    for (mask_w, mask_h, w, h) in shapes {
        let mut doc = Document::new_empty();
        let mask = doc.add(Object::Stream(gray(mask_w as i64, mask_h as i64, &vec![0x80; mask_w * mask_h])));
        let mut image = gray(w as i64, h as i64, &vec![0x40; w * h]);
        image.dict.set(b"SMask".to_vec(), Object::Ref(mask));
        let image = doc.add(Object::Stream(image));
        let (name, png) = crate::image_file(&doc, image).unwrap_or_else(|e| panic!("{mask_w} × {mask_h} on {w} × {h}: {e}"));
        assert_eq!(name, "png");
        let decoded =
            craft_image_codecs::decode_as_with(craft_image_codecs::Format::Png, &png, &craft_image_codecs::DecodeOptions::default()).unwrap();
        assert_eq!((decoded.width() as usize, decoded.height() as usize, decoded.layout()), (w, h, craft_image_codecs::ChannelLayout::Rgba));
        let rgba = decoded.as_u8().unwrap();
        assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[3].abs_diff(0x80u8) <= 1), "{mask_w} × {mask_h} on {w} × {h}");
    }
}

/// The long way round is for proportions far apart: up to a quarter over the larger image the
/// buffer is no danger, and such a mask scales as it always did, to the byte. Noise, as a flat mask comes
/// out the same either way.
#[test]
fn proportions_up_to_the_limit_scale_as_they_did() {
    let noise = |w: u32, h: u32| {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let px = (0..w * h)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        image::GrayImage::from_raw(w, h, px).unwrap()
    };
    // Each exactly a quarter over the larger: the source's size, then the target's.
    for (mw, mh, w, h) in [(25, 16, 10, 20), (20, 5, 16, 25)] {
        let mask = noise(mw, mh);
        let direct = image::imageops::resize(&mask, w, h, image::imageops::FilterType::Triangle);
        assert_eq!(crate::extract::scaled(&mask, w, h), direct, "{mw} × {mh} to {w} × {h}");
    }
    // A step past it goes the long way, which is how to tell.
    let mask = noise(25, 15);
    let direct = image::imageops::resize(&mask, 10, 20, image::imageops::FilterType::Triangle);
    assert_ne!(crate::extract::scaled(&mask, 10, 20), direct);
    // A mask of its image's size comes through as it is.
    let mask = noise(20, 10);
    assert_eq!(crate::extract::scaled(&mask, 20, 10), mask);
}

/// A CMYK JPEG past the decoder's Extended XMP bound is still decoded (its chunks left out) and
/// exported with the colours the page shows, not written as stored, which inverts them.
#[test]
fn a_cmyk_jpeg_flooded_with_extended_xmp_is_exported_in_its_colours() {
    let jpeg = crate::upright_image::tests::with_extended_xmp_chunks(&flat_four_component_jpeg([255, 0, 0, 0], 0), 5_000);
    let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
    with_image(&mut doc, |doc| {
        let mut d = image_dict(8, 8, "DeviceCMYK", 8);
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let m = doc.add(Object::Stream(Stream::from_raw(image_dict(8, 8, "DeviceGray", 8), vec![255; 64])));
        d.set(b"SMask".to_vec(), Object::Ref(m));
        Stream::from_raw(d, jpeg.clone())
    });
    let (_, rgba) = exported_rgba(&doc);
    assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[0] <= 6 && p[1] >= 249 && p[2] >= 249), "{:?}", &rgba[..4]);
}

/// Stripping leaves everything but the Extended XMP chunks, byte for byte.
#[test]
fn stripping_extended_xmp_leaves_the_rest_of_the_jpeg() {
    let plain = flat_four_component_jpeg([255, 0, 0, 0], 0);
    let flooded = crate::upright_image::tests::with_extended_xmp_chunks(&plain, 3);
    assert_ne!(flooded, plain);
    // The helper puts a stray byte before the chunks, which the decoder skips: it stays.
    assert_eq!(crate::upright_image::without_extended_xmp(&flooded), [&plain[..2], b"\0".as_slice(), &plain[2..]].concat());
}

#[test]
fn convertible_is_the_image_and_text_extensions() {
    let both: Vec<&str> = IMAGE_EXTENSIONS.iter().chain(TEXT_EXTENSIONS.iter()).copied().collect();
    assert_eq!(both, CONVERTIBLE.to_vec());
    assert!(OFFICE_EXTENSIONS.iter().all(|e| !CONVERTIBLE.contains(e) && *e != "pdf"));
}

#[test]
fn office_documents_are_their_own_kind() {
    assert_eq!(source_kind("Report.docx", b"PK\x03\x04\x14\x00"), Some(SourceKind::Office));
    assert_eq!(source_kind("Budget.xls", &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]), Some(SourceKind::Office));
    // A PDF saved with a Word name is still a PDF; a ZIP that isn't named like Office is nothing.
    assert_eq!(source_kind("Report.docx", b"%PDF-1.7\n"), Some(SourceKind::Pdf));
    assert_eq!(source_kind("photos.zip", b"PK\x03\x04\x14\x00"), None);
}

#[test]
fn flate_wrapped_jpeg_exports_with_and_without_a_soft_mask() {
    for masked in [false, true] {
        let jpeg = real_jpeg();
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |doc| {
            let mut d = image_dict(4, 2, "DeviceGray", 8);
            d.set(b"Filter".to_vec(), Object::Array(vec![Object::name("FlateDecode"), Object::name("DCTDecode")]));
            if masked {
                let mask = Stream::from_raw(image_dict(4, 2, "DeviceGray", 8), vec![0, 255, 0, 255, 255, 0, 255, 0]);
                d.set(b"SMask".to_vec(), Object::Ref(doc.add(Object::Stream(mask))));
            }
            Stream::from_raw(d, pdfcraft_filters::encode_flate(&jpeg))
        });
        let doc = reopen(&doc);
        let out = crate::extract::extract_images(&doc, &[0], 0);
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        assert_eq!(out.images.len(), 1);
        if masked {
            assert_eq!(out.images[0].extension, "png");
            assert_eq!(alphas(&exported_png_pixels(&out.images[0].data)), vec![0, 255, 0, 255, 255, 0, 255, 0]);
        } else {
            assert_eq!(out.images[0].extension, "jpg");
            assert_eq!(out.images[0].data, jpeg);
        }
    }
}

#[test]
fn flate_wrapped_jpeg_rejects_corruption_and_spent_budget() {
    for corrupt in [false, true] {
        let mut doc = from_images(&[("flat.png".into(), png_bytes(false))]).unwrap();
        with_image(&mut doc, |_| {
            let mut d = image_dict(4, 2, "DeviceGray", 8);
            d.set(b"Filter".to_vec(), Object::Array(vec![Object::name("FlateDecode"), Object::name("DCTDecode")]));
            let bytes = if corrupt { vec![1, 2, 3] } else { pdfcraft_filters::encode_flate(&real_jpeg()) };
            Stream::from_raw(d, bytes)
        });
        let doc = reopen(&doc);
        let mut budget = pdfcraft_cos::ImageBudget::with_work(if corrupt { u64::MAX } else { 0 });
        let out = crate::extract::extract_images_within(&doc, &[0], 0, &mut budget, usize::MAX);
        assert!(out.images.is_empty());
        assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    }
}

#[test]
fn shared_pcx_keeps_monochrome_policy_and_resolution() {
    let mut bytes = pcx_header(2, 1, 1, 2, 2, 1);
    bytes[16..22].copy_from_slice(&[100, 20, 30, 10, 200, 40]);
    bytes[12..14].copy_from_slice(&144u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&288u16.to_le_bytes());
    bytes.extend_from_slice(&[0x80, 0]);
    let image = super::pcx("legacy.pcx", &bytes).unwrap();
    assert_eq!(image.data, [255, 255, 255, 0, 0, 0]);
    assert_eq!(image.dpi, (144.0, 288.0));
    bytes[12..14].fill(0);
    assert_eq!(super::pcx("legacy.pcx", &bytes).unwrap().dpi, (72.0, 72.0));
}

#[test]
fn shared_pcx_rejects_zero_length_runs_and_oversized_planes() {
    let mut zero = pcx_header(5, 8, 3, 1, 1, 1);
    zero.extend_from_slice(&[0xC0, 9, 1, 2, 3]);
    assert!(super::pcx("zero.pcx", &zero).is_err());
    let oversized = pcx_header(5, 8, 3, u16::MAX, 1, u16::MAX);
    assert!(super::pcx("large.pcx", &oversized).is_err());
    let rgba = pcx_header(5, 8, 4, 1, 1, 1);
    assert!(super::pcx("rgba.pcx", &rgba).is_err(), "do not silently expand accepted layouts");
}

#[test]
fn shared_pcx_keeps_version_four_rgb_and_palette_pixels() {
    let mut rgb = pcx_header(4, 8, 3, 1, 1, 1);
    rgb.extend_from_slice(&[10, 20, 30]);
    assert!(super::is_image(&rgb));
    assert_eq!(super::pcx("windows.pcx", &rgb).unwrap().data, [10, 20, 30]);
    let mut palette = pcx_header(4, 1, 2, 1, 1, 1);
    palette[25..28].copy_from_slice(&[4, 5, 6]);
    palette.extend_from_slice(&[0x80, 0x80]);
    assert_eq!(super::pcx("windows.pcx", &palette).unwrap().data, [4, 5, 6]);
    assert!(from_images(&[("windows.pcx".into(), rgb)]).is_ok());
}

/// `keys` of image stream `r` given by reference, each to an object holding its value.
fn by_reference(doc: &mut Document, r: ObjRef, keys: &[&[u8]]) {
    let Object::Stream(mut s) = (*doc.get(r)).clone() else { panic!("{r:?} is not a stream") };
    for key in keys {
        let value = s.dict.get(key).cloned().unwrap();
        let held = doc.add(value);
        s.dict.set(key.to_vec(), Object::Ref(held));
    }
    doc.set(r, Object::Stream(s));
}

/// (#7862) A `/Width` or `/Height` given by reference (ISO 32000-2 §7.3.10) is read like a
/// direct one: Export all images writes the image at its size, as Save image as does, a JPEG as
/// is and others as PNG, with a soft mask whose size is given so too.
#[test]
fn image_sizes_given_by_reference_are_read() {
    let files = [("scan.jpg", jpeg_bytes()), ("flat.png", png_bytes(false)), ("photo.png", png_bytes(true))];
    for (name, bytes) in files {
        let made = reopen(&from_images(&[(name.into(), bytes)]).unwrap());
        let direct = extract_images(&made, &[0], 0);
        assert!(direct.skipped.is_empty() && direct.images.len() == 1, "{name}: {:?}", direct.skipped);
        let want = &direct.images[0];
        const BY_REFERENCE: [&[&[u8]]; 3] = [&[b"Width"], &[b"Height"], &[b"Width", b"Height"]];
        for keys in BY_REFERENCE {
            let mut doc = made.clone();
            let image = want.object;
            by_reference(&mut doc, image, keys);
            let mask = match &*doc.get(image) {
                Object::Stream(s) => s.dict.reference(b"SMask"),
                _ => None,
            };
            if let Some(mask) = mask {
                by_reference(&mut doc, mask, keys);
            }
            let doc = reopen(&doc);
            let out = extract_images(&doc, &[0], 0);
            let what = format!("{name}, {:?} by reference", keys.iter().map(|k| String::from_utf8_lossy(k)).collect::<Vec<_>>());
            assert!(out.skipped.is_empty(), "{what}: {:?}", out.skipped);
            let got: Vec<_> = out.images.iter().map(|i| (i.extension, i.width, i.height, &i.data)).collect();
            assert_eq!(got, [(want.extension, want.width, want.height, &want.data)], "{what}");
            assert_eq!(image_file(&doc, out.images[0].object).unwrap(), (want.extension, want.data.clone()), "{what}: Save image as");
        }
    }
}

/// (#7862) An image whose size can't be read, a reference to no object or to something other
/// than an integer among them, isn't written, and is listed under skipped with the reason.
#[test]
fn an_image_whose_size_cant_be_read_is_listed_as_skipped() {
    let made = reopen(&from_images(&[("scan.jpg".into(), jpeg_bytes())]).unwrap());
    let image = extract_images(&made, &[0], 0).images[0].object;
    let missing = ObjRef { num: 9_999, generation: 0 };
    for width in [Object::Ref(missing), Object::String(PdfString::literal(b"64".to_vec())), Object::Real(64.5)] {
        let mut doc = made.clone();
        let Object::Stream(mut s) = (*doc.get(image)).clone() else { panic!("{image:?} is the image") };
        let given = match width.clone() {
            missing @ Object::Ref(_) => missing,
            other => Object::Ref(doc.add(other)),
        };
        s.dict.set(b"Width".to_vec(), given);
        doc.set(image, Object::Stream(s));
        let doc = reopen(&doc);
        for min_side in [0, 1] {
            let out = extract_images(&doc, &[0], min_side);
            assert!(out.images.is_empty(), "{width:?}");
            assert_eq!(out.skipped, [(0, image, "the image has no size".to_string())], "{width:?}, min_side {min_side}");
        }
    }
}

/// A4 in points, as `pdfcraft-print`'s paper table has it (the tools resolve the name there).
const A4: (f64, f64) = (595.28, 841.89);

#[test]
fn a_fixed_page_scales_the_image_to_fit_and_centres_it() {
    // 4 x 2 points at 72 dpi: wider than A4's proportions, so the width is the limit.
    let fit = ImagePage::fixed(A4, false);
    let ((pw, ph), (dw, dh, x, y)) = fit.place(4.0, 2.0);
    assert_eq!((pw, ph), A4, "the sheet keeps the size it was given");
    assert!((dw - A4.0).abs() < 1e-9, "the wide side fills the page: {dw}");
    assert!((dh - A4.0 / 2.0).abs() < 1e-9, "and the aspect ratio is kept: {dh}");
    assert!(x.abs() < 1e-9 && (y - (A4.1 - dh) / 2.0).abs() < 1e-9, "centred: {x}, {y}");
    // Nothing is ever cropped or stretched.
    assert!(dw <= pw + 1e-9 && dh <= ph + 1e-9);
    assert!((dw / dh - 2.0).abs() < 1e-9, "aspect ratio kept");

    // A tall image on the same sheet is limited by the height instead.
    let (_, (dw, dh, x, y)) = fit.place(2.0, 4.0);
    assert!((dh - A4.1).abs() < 1e-9 && (dw - A4.1 / 2.0).abs() < 1e-9, "{dw} x {dh}");
    assert!(y.abs() < 1e-9 && (x - (A4.0 - dw) / 2.0).abs() < 1e-9);

    // An image smaller than the sheet is enlarged to fit it, not left in a corner.
    let (_, (dw, dh, ..)) = fit.place(10.0, 10.0);
    assert!((dw - A4.0).abs() < 1e-9 && (dh - A4.0).abs() < 1e-9, "a square fills the narrow side");
}

#[test]
fn turning_the_sheet_follows_the_image_but_leaves_a_square_alone() {
    let turn = ImagePage::fixed(A4, true);
    // A landscape image turns a portrait sheet; a portrait one leaves it.
    assert_eq!(turn.place(4.0, 2.0).0, (A4.1, A4.0), "landscape photo, landscape sheet");
    assert_eq!(turn.place(2.0, 4.0).0, A4, "portrait photo, portrait sheet");
    // A landscape sheet turns the other way for a portrait image.
    let landscape = ImagePage::fixed((A4.1, A4.0), true);
    assert_eq!(landscape.place(2.0, 4.0).0, A4);
    // A square image is neither, so the sheet is left as asked for.
    assert_eq!(turn.place(5.0, 5.0).0, A4, "a square never turns the sheet");
    // Without turning, the sheet is whatever it was given.
    assert_eq!(ImagePage::fixed(A4, false).place(4.0, 2.0).0, A4);
}

#[test]
fn image_pages_sized_by_the_image_are_unchanged() {
    // The default must still put the page exactly on the image, at the origin.
    assert_eq!(ImagePage::Image.place(4.0, 2.0), ((4.0, 2.0), (4.0, 2.0, 0.0, 0.0)));
    assert_eq!(ImagePage::default(), ImagePage::Image);
    let images = [("photo.png".into(), png_bytes(true)), ("scan.jpg".into(), jpeg_bytes())];
    let by_image = from_images_with(&images, ImageResolution::Embedded, ImagePage::Image).unwrap();
    assert_eq!(reopen(&by_image).bytes(), reopen(&from_images(&images).unwrap()).bytes(), "the same file as before");
}

#[test]
fn a_set_of_differently_shaped_images_lands_on_one_paper_size() {
    // #3273: a 4 x 2 and a 3 x 2 image gave pages of two different sizes, neither of them paper.
    let images = [("photo.png".into(), png_bytes(true)), ("scan.jpg".into(), jpeg_bytes())];
    let doc = reopen(&from_images_with(&images, ImageResolution::Embedded, ImagePage::fixed(A4, false)).unwrap());
    let p = pages(&doc);
    assert_eq!(p.len(), 2);
    for d in &p {
        let m = media(d);
        assert!((m[2] - A4.0).abs() < 0.001 && (m[3] - A4.1).abs() < 0.001, "every page is A4: {m:?}");
    }
    // The image is drawn scaled and centred, not at the page's origin.
    let c = doc.resolve(p[0].get(b"Contents").unwrap());
    let Object::Stream(s) = &*c else { panic!("expected a content stream") };
    let text = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
    assert!(text.contains("595.280 0 0 297.640 0.000 272.125 cm"), "scaled to the width and centred: {text}");

    // Turning gives the landscape images landscape sheets instead.
    let doc = reopen(&from_images_with(&images, ImageResolution::Embedded, ImagePage::fixed(A4, true)).unwrap());
    for d in pages(&doc).iter() {
        let m = media(d);
        assert!((m[2] - A4.1).abs() < 0.001 && (m[3] - A4.0).abs() < 0.001, "turned for a wide image: {m:?}");
    }
}

#[test]
fn an_unusable_page_size_is_refused_and_nothing_is_written() {
    let images = [("photo.png".into(), png_bytes(true))];
    for size in [(0.0, 100.0), (100.0, 0.0), (2.9, 100.0), (f64::NAN, 100.0), (100.0, f64::INFINITY), (20_000.0, 100.0), (-5.0, 100.0)] {
        let page = ImagePage::fixed(size, true);
        assert!(matches!(from_images_with(&images, ImageResolution::Embedded, page), Err(CreateError::Invalid(_))), "{size:?}");
    }
    // The largest page PDF allows is fine.
    assert!(from_images_with(&images, ImageResolution::Embedded, ImagePage::fixed((14_400.0, 14_400.0), true)).is_ok());
}

/// A fixed page is filled by the image whatever its resolution: a tiny image at a high dpi is
/// enlarged to the sheet, not left small on it. `MAX_SIDE` bounds a page side, which
/// `ImagePage::check` has already applied, so it must not also cap the fit scale.
#[test]
fn a_tiny_high_dpi_image_still_fills_its_fixed_page() {
    let images = [("photo.png".into(), png_bytes(true))];
    // 4 x 2 px at 1200 dpi is 0.24 x 0.12 pt: the fit scale is 60000, far past MAX_SIDE.
    let page = ImagePage::fixed((MAX_SIDE, MAX_SIDE), false);
    let doc = reopen(&from_images_with(&images, ImageResolution::Dpi(1200.0), page).unwrap());
    let p = pages(&doc);
    let c = doc.resolve(p[0].get(b"Contents").unwrap());
    let Object::Stream(s) = &*c else { panic!("expected a content stream") };
    let text = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
    assert!(text.contains("14400.000 0 0 7200.000 0.000 3600.000 cm"), "the image should span the full 14400 pt page: {text}");
}

/// `w`×`h` pixels no two of which are alike nearby; with `alpha`, from clear on the left to opaque on the right.
fn test_picture(w: u32, h: u32, alpha: bool) -> craft_image_codecs::Image {
    let layout = if alpha { craft_image_codecs::ChannelLayout::Rgba } else { craft_image_codecs::ChannelLayout::Rgb };
    let px = (0..h).flat_map(|y| (0..w).map(move |x| [x * 5 % 256, y * 7 % 256, (x + y) * 3 % 256, x * 255 / (w - 1).max(1)]));
    let data = px.flat_map(|p| p.into_iter().take(if alpha { 4 } else { 3 })).map(|v| v as u8).collect();
    craft_image_codecs::Image::from_u8(w, h, layout, data).unwrap()
}

fn plain_png(img: &craft_image_codecs::Image) -> Vec<u8> {
    craft_image_codecs::encode(img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
}

fn webp_of(img: &craft_image_codecs::Image, webp_lossless: bool) -> Vec<u8> {
    let opts = craft_image_codecs::EncodeOptions { webp_lossless, webp_quality: 90, ..Default::default() };
    craft_image_codecs::encode(img, craft_image_codecs::Format::WebP, &opts).unwrap()
}

fn riff_chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let pad = vec![0; data.len() % 2];
    [&id[..], &(data.len() as u32).to_le_bytes(), data, &pad].concat()
}

/// A WebP in the extended form: its `VP8X` header with `flags` for a `w`×`h` canvas, then `chunks`.
fn extended_webp(flags: u8, w: u32, h: u32, chunks: &[Vec<u8>]) -> Vec<u8> {
    let head = [&[flags, 0, 0, 0], &(w - 1).to_le_bytes()[..3], &(h - 1).to_le_bytes()[..3]].concat();
    let body = [b"WEBP".to_vec(), riff_chunk(b"VP8X", &head), chunks.concat()].concat();
    riff_chunk(b"RIFF", &body)
}

/// The picture chunk of a WebP `webp_of` wrote without metadata.
fn picture_chunk(webp: &[u8]) -> Vec<u8> {
    assert!(webp[12..].starts_with(b"VP8L") || webp[12..].starts_with(b"VP8 "), "a bare picture");
    webp[12..].to_vec()
}

/// The first page of a PDF made from `bytes`, whatever the file is called.
fn page_from(name: &str, bytes: &[u8]) -> Document {
    reopen(&from_images(&[(name.into(), bytes.to_vec())]).unwrap())
}

/// #5311: a WebP, which browsers often save as `.jpg`, becomes the page a PNG of the same picture
/// becomes: the same size, pixels, transparency and colour space.
#[test]
fn a_webp_becomes_the_page_its_png_does() {
    for (w, h, alpha) in [(1, 1, false), (1, 1, true), (5, 3, false), (5, 3, true), (60, 40, false), (60, 40, true)] {
        for name in ["photo.webp", "photo.jpg", "photo"] {
            for lossless in [true, false] {
                let case = format!("{w}x{h} {name}, alpha {alpha}, lossless {lossless}");
                let img = test_picture(w, h, alpha);
                let webp = webp_of(&img, lossless);
                assert_eq!(source_kind(name, &webp), Some(SourceKind::Image), "{case}");
                let (page, png) = (page_from(name, &webp), page_from("photo.png", &plain_png(&img)));
                assert_eq!(media(&pages(&page)[0]), media(&pages(&png)[0]), "{case}");
                let (got, want) = (image_of(&page, 0), image_of(&png, 0));
                assert_eq!((got.int(b"Width"), got.int(b"Height")), (want.int(b"Width"), want.int(b"Height")), "{case}");
                assert_eq!(got.contains(b"SMask"), want.contains(b"SMask"), "{case}");
                let (got, want) = (exported_rgba(&page).1, exported_rgba(&png).1);
                assert_eq!(alphas(&got), alphas(&want), "{case}: transparency is never lossy");
                if lossless {
                    let visible = |px: &[u8]| px.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).copied().collect::<Vec<_>>();
                    assert_eq!(visible(&got), visible(&want), "{case}");
                }
            }
        }
    }
}

/// A WebP of only black and white is stored at one bit per pixel, as other pictures are.
#[test]
fn a_black_and_white_webp_is_stored_at_one_bit() {
    let data = (0..64 * 32).flat_map(|i| [if i / 7 % 2 == 0 { 0 } else { 255 }; 3]).collect();
    let img = craft_image_codecs::Image::from_u8(64, 32, craft_image_codecs::ChannelLayout::Rgb, data).unwrap();
    let doc = page_from("scan.webp", &webp_of(&img, true));
    assert_eq!(image_of(&doc, 0).int(b"BitsPerComponent"), Some(1));
    assert_eq!(exported_rgba(&doc).1, img.to_rgba8());
}

/// A camera's EXIF block: orientation `o`, 144 dpi across and 72 dpi down as stored.
fn camera_exif(o: u8) -> Vec<u8> {
    let mut exif = b"II\x2a\0\x08\0\0\0\x04\0".to_vec();
    for (tag, kind, value) in [(0x112u16, 3u16, u32::from(o)), (0x11A, 5, 62), (0x11B, 5, 70), (0x128, 3, 2)] {
        exif.extend_from_slice(&[tag.to_le_bytes(), kind.to_le_bytes()].concat());
        exif.extend_from_slice(&[1u32.to_le_bytes(), value.to_le_bytes()].concat());
    }
    exif.extend_from_slice(&[0u32, 144, 1, 72, 1].map(u32::to_le_bytes).concat());
    exif
}

/// Each EXIF Orientation turns a WebP as it turns a JPEG of the same picture, and its resolution with it.
#[test]
fn a_webp_with_an_exif_orientation_is_turned_as_a_jpeg_is() {
    // Four 16×16 squares over two rows: every turn and flip puts other colours in the corners.
    let square = |x: u32, y: u32| [[230, 20, 20], [20, 200, 20], [20, 20, 230], [230, 230, 20]][(y / 16 * 2 + x / 32) as usize];
    let data = (0..32).flat_map(|y| (0..64).flat_map(move |x| square(x, y))).collect();
    let img = craft_image_codecs::Image::from_u8(64, 32, craft_image_codecs::ChannelLayout::Rgb, data).unwrap();
    let jpeg = craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let mut shown = std::collections::HashSet::new();
    for o in 1..=8 {
        let exif = camera_exif(o);
        let payload = [b"Exif\0\0", exif.as_slice()].concat();
        let app1 = [&[0xFF, 0xE1], &(payload.len() as u16 + 2).to_be_bytes()[..], &payload].concat();
        let turned_jpeg = page_from("photo.jpg", &[&jpeg[..2], &app1, &jpeg[2..]].concat());
        // Some writers keep the JPEG prefix in a WebP's EXIF chunk.
        for exif in [&exif, &payload] {
            let webp = extended_webp(0x08, 64, 32, &[picture_chunk(&webp_of(&img, true)), riff_chunk(b"EXIF", exif)]);
            let doc = page_from("photo.webp", &webp);
            let size = |d: &Document| (image_of(d, 0).int(b"Width").unwrap() as usize, image_of(d, 0).int(b"Height").unwrap() as usize);
            assert_eq!(size(&doc), size(&turned_jpeg), "orientation {o}");
            // 64 px at 144 dpi and 32 px at 72 dpi: 32 × 32 pt, whichever way up.
            assert_eq!(media(&pages(&doc)[0]), [0.0, 0.0, 32.0, 32.0], "orientation {o}");
            let (w, h) = size(&doc);
            let corners = |d: &Document| {
                let px = exported_rgba(d).1;
                [(4, 4), (w - 5, 4), (4, h - 5), (w - 5, h - 5)].map(|(x, y)| <[u8; 3]>::try_from(&px[(y * w + x) * 4..][..3]).unwrap())
            };
            let (got, want) = (corners(&doc), corners(&turned_jpeg));
            assert!(got.iter().flatten().zip(want.iter().flatten()).all(|(a, b)| a.abs_diff(*b) < 40), "orientation {o}: {got:?}, {want:?}");
            shown.insert(got);
        }
    }
    assert_eq!(shown.len(), 8, "every orientation looks different");
}

/// A WebP's colour profile is kept, or left out when it can't describe the picture, as a PNG's is.
#[test]
fn a_webp_keeps_its_colour_profile_as_a_png_does() {
    for (space, alpha) in [(b"RGB ", false), (b"RGB ", true), (b"CMYK", false), (b"GRAY", false)] {
        let mut img = test_picture(6, 4, alpha);
        img.icc = Some(icc_profile(space));
        let tag = |doc: &Document| icc_of(doc, &image_of(doc, 0)).map(|(n, alternate, profile, _)| (n, alternate, profile));
        let png = tag(&page_from("a.png", &plain_png(&img)));
        for lossless in [true, false] {
            assert_eq!(tag(&page_from("a.webp", &webp_of(&img, lossless))), png, "{space:?}, alpha {alpha}");
        }
        assert_eq!(png.is_some(), space == b"RGB ");
    }
}

/// An animated WebP is its first frame, as a GIF is.
#[test]
fn an_animated_webp_is_its_first_frame() {
    let frame = |rgb: [u8; 3]| {
        let img = craft_image_codecs::Image::from_u8(8, 6, craft_image_codecs::ChannelLayout::Rgb, rgb.repeat(48)).unwrap();
        let head = [&[0; 6][..], &[7, 0, 0, 5, 0, 0], &[100, 0, 0, 0]].concat();
        riff_chunk(b"ANMF", &[head, picture_chunk(&webp_of(&img, true))].concat())
    };
    let webp = extended_webp(0x02, 8, 6, &[riff_chunk(b"ANIM", &[0; 6]), frame([250, 10, 10]), frame([10, 10, 250])]);
    let doc = page_from("a.webp", &webp);
    assert_eq!(pages(&doc).len(), 1);
    let px = exported_rgba(&doc).1;
    assert!(px.as_chunks::<4>().0.iter().all(|p| p[0] > 200 && p[2] < 50), "the first frame's red: {px:?}");
}

/// A WebP that is cut short or lies about its size is refused, not drawn wrong or allocated for.
#[test]
fn a_damaged_webp_is_refused() {
    let refused = |bytes: &[u8], what: &str| match from_images(&[("photo.webp".into(), bytes.to_vec())]) {
        Err(CreateError::Image(name, message)) => {
            assert_eq!(name, "photo.webp", "{what}");
            message
        }
        other => panic!("{what}: {:?}", other.map(|_| ())),
    };
    for (alpha, lossless) in [(false, true), (false, false), (true, true), (true, false)] {
        let webp = webp_of(&test_picture(60, 40, alpha), lossless);
        for cut in 0..webp.len() * 3 / 4 {
            refused(&webp[..cut], &format!("alpha {alpha}, lossless {lossless}, {cut} of {} bytes", webp.len()));
        }
    }
    // A lossless picture's header holds its size in 14 bits a side: the largest, over next to no data.
    let mut huge = webp_of(&test_picture(5, 3, false), true);
    huge[21..25].copy_from_slice(&0x0FFF_BFFEu32.to_le_bytes());
    let message = refused(&huge, "16383×16383");
    assert!(message.contains("too large"), "{message}");
    // The refusal of anything else names WebP among the formats that work.
    assert!(refused(b"RIFF0000WAVEfmt ", "a sound").contains("WebP"));
}
