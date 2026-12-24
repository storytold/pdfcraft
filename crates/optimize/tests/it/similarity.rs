//! Keep-if-similar JPEG: an image set to JPEG is written at the lowest quality that still meets a
//! structural similarity target, or left as it is when even the setting's quality misses it.

use pdfcraft_cos::{Dict, Document, ImageBudget, MAX_DECODED, ObjRef, Object, Stream};
use pdfcraft_optimize::{Compression, ImageSettings, JpegSimilarity, Settings, WhenMissed, optimize};

const SIDE: u32 = 256;

/// Fine pixel-level noise (a xorshift sequence): detail JPEG smears, though it still stores it
/// smaller than Flate can.
fn fine_noise() -> Vec<u8> {
    let mut x = 0x9E37_79B9_u32;
    (0..SIDE * SIDE * 3)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x.to_le_bytes()[0]
        })
        .collect()
}

/// A smooth gradient with a little texture: a photo, which JPEG keeps well.
fn photo() -> Vec<u8> {
    (0..SIDE * SIDE)
        .flat_map(|i| {
            let (x, y) = (i % SIDE, i / SIDE);
            [(x * 255 / SIDE) as u8 ^ ((x ^ y) & 3) as u8, (y * 255 / SIDE) as u8, 128]
        })
        .collect()
}

/// A document with one Flate RGB image of `px`, drawn at 72 ppi (never resampled).
fn document(px: &[u8]) -> (Document, ObjRef) {
    let mut doc = Document::new_empty();
    let mut d = Dict::new();
    for (k, v) in [("Width", SIDE), ("Height", SIDE), ("BitsPerComponent", 8)] {
        d.set(k.as_bytes().to_vec(), Object::Int(i64::from(v)));
    }
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
    let image = doc.add(Object::Stream(Stream::flate(d, px)));
    let pages = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).unwrap();
    let mut xobjects = Dict::new();
    xobjects.set(b"Im".to_vec(), Object::Ref(image));
    let mut resources = Dict::new();
    resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
    let content = doc.add(Object::Stream(Stream::from_raw(Dict::new(), format!("q {SIDE} 0 0 {SIDE} 0 0 cm /Im Do Q").into_bytes())));
    let mut p = Dict::new();
    p.set(b"Type".to_vec(), Object::name("Page"));
    p.set(b"Parent".to_vec(), Object::Ref(pages));
    p.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]));
    p.set(b"Resources".to_vec(), Object::Dict(resources));
    p.set(b"Contents".to_vec(), Object::Ref(content));
    let page = doc.add(Object::Dict(p));
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    (doc, image)
}

fn settings(similarity: Option<JpegSimilarity>, quality: u8) -> Settings {
    let jpeg = ImageSettings { downsample: false, compression: Compression::Jpeg(quality), ..ImageSettings::REDUCE };
    Settings { color: jpeg, gray: jpeg, jpeg_similarity: similarity, ..Settings::default() }
}

/// The image after optimizing with `similarity`, its samples, and the report.
fn optimized(px: &[u8], similarity: Option<JpegSimilarity>) -> (Stream, Vec<u8>, pdfcraft_optimize::Report) {
    optimized_at(px, similarity, 60)
}

/// [`optimized`] with the JPEG quality the settings ask for.
fn optimized_at(px: &[u8], similarity: Option<JpegSimilarity>, quality: u8) -> (Stream, Vec<u8>, pdfcraft_optimize::Report) {
    let (mut doc, image) = document(px);
    let report = optimize(&mut doc, &settings(similarity, quality)).unwrap();
    let Object::Stream(s) = &*doc.get(image) else { panic!("not a stream") };
    let samples = if is_jpeg(s) {
        let decoded = craft_jpeg::decode(&s.raw, &craft_jpeg::Limits::default(), Some(1)).unwrap();
        let craft_jpeg::Samples::U8(px) = decoded.samples else { panic!("8-bit samples") };
        px
    } else {
        ImageBudget::with_work(u64::MAX).decode(&doc, s, MAX_DECODED).unwrap()
    };
    (s.clone(), samples, report)
}

fn is_jpeg(s: &Stream) -> bool {
    s.dict.name(b"Filter") == Some(&b"DCTDecode"[..])
}

/// The score the search holds a target to: the original's ink windows, mean and worst 5%.
fn similarity(a: &[u8], b: &[u8]) -> f64 {
    pdfcraft_compare::sample_ink_similarity(a, b, (SIDE, SIDE), 3).unwrap().score()
}

/// The whole-image mean, which a mostly blank page keeps near 1.
fn whole_image_similarity(a: &[u8], b: &[u8]) -> f64 {
    pdfcraft_compare::sample_similarity(a, b, (SIDE, SIDE), 3).unwrap()
}

/// A white page with faint grain and rows of thin text-like strokes (2 pixels wide, 9 tall), in RGB.
fn white_page_with_strokes() -> Vec<u8> {
    let side = SIDE as usize;
    // Faint paper grain keeps Flate from storing the page smaller than any JPEG could.
    let mut seed = 0x1234_5678_u32;
    let mut grey: Vec<u8> = (0..side * side)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            255 - (seed.to_le_bytes()[0] % 3)
        })
        .collect();
    for top in (12..side - 20).step_by(64) {
        for x in (10..side - 10).step_by(30) {
            for y in top..top + 9 {
                grey[y * side + x] = 20;
                grey[y * side + x + 1] = 20;
            }
        }
    }
    grey.iter().flat_map(|&v| [v, v, v]).collect()
}

#[test]
fn detail_a_jpeg_would_smear_is_kept_as_it_was() {
    let px = fine_noise();
    let (plain, plain_px, _) = optimized(&px, None);
    let target = 0.999;
    assert!(is_jpeg(&plain) && similarity(&px, &plain_px) < target, "without a target the noise becomes a smeared JPEG");

    let keep = JpegSimilarity::new(target, WhenMissed::KeepImage);
    let (kept, kept_px, report) = optimized(&px, Some(keep));
    assert!(!is_jpeg(&kept), "{:?}", kept.dict);
    assert_eq!(kept_px, px, "the samples are the original's");
    assert_eq!((report.images_dissimilar, report.images_recompressed), (1, 0), "{report:?}");

    let write = JpegSimilarity::new(target, WhenMissed::WriteAtQuality);
    let (written, _, report) = optimized(&px, Some(write));
    assert!(is_jpeg(&written), "written at the setting's quality all the same");
    assert_eq!(written.raw, plain.raw, "as without a target");
    assert_eq!((report.images_dissimilar, report.images_recompressed), (1, 1), "{report:?}");
}

#[test]
fn a_photo_is_written_at_a_lower_quality_that_still_meets_the_target() {
    let px = photo();
    let (plain, plain_px, _) = optimized(&px, None);
    let at_ceiling = similarity(&px, &plain_px);
    // A target below what the setting's quality reaches leaves room to go lower.
    let target = at_ceiling - 0.05;
    let (searched, searched_px, report) = optimized(&px, Some(JpegSimilarity::new(target, WhenMissed::KeepImage)));
    assert!(is_jpeg(&searched));
    let got = similarity(&px, &searched_px);
    assert!(got >= target, "{got} < {target}");
    assert!(searched.raw.len() < plain.raw.len(), "{} ≥ {}", searched.raw.len(), plain.raw.len());
    assert_eq!(report.images_dissimilar, 0, "{report:?}");
}

/// A mostly white page passes a whole-image score at any quality, so a search that trusted it
/// would write the text at quality 1; the search holds the score to where the original has ink.
#[test]
fn a_white_page_with_thin_strokes_is_not_written_where_only_its_paper_passes() {
    let px = white_page_with_strokes();
    let target = 0.9;
    let (_, q1_px, _) = optimized_at(&px, None, 1);
    assert!(
        whole_image_similarity(&px, &q1_px) >= target,
        "the paper alone carries quality 1 past the target: {}",
        whole_image_similarity(&px, &q1_px)
    );
    assert!(similarity(&px, &q1_px) < target, "its strokes do not: {}", similarity(&px, &q1_px));

    // The floor is lowered to 1 so that only the score, not the floor, keeps it from quality 1.
    let search = JpegSimilarity { min_quality: 1, ..JpegSimilarity::new(target, WhenMissed::KeepImage) };
    let (kept, searched_px, report) = optimized_at(&px, Some(search), 90);
    assert_ne!(searched_px, q1_px, "not quality 1");
    if is_jpeg(&kept) {
        assert!(similarity(&px, &searched_px) >= target, "{}", similarity(&px, &searched_px));
        assert_eq!(report.images_dissimilar, 0, "{report:?}");
    } else {
        assert_eq!((searched_px, report.images_dissimilar), (px, 1), "kept as it was, and said so");
    }
}

/// The floor stops the search short of a quality the score alone would accept.
#[test]
fn the_quality_floor_holds_the_search_up() {
    let px = photo();
    let easy = 0.05;
    let free = JpegSimilarity { min_quality: 1, ..JpegSimilarity::new(easy, WhenMissed::KeepImage) };
    let floored = JpegSimilarity { min_quality: 70, ..free };
    let (_, low_px, _) = optimized_at(&px, Some(free), 90);
    let (_, high_px, _) = optimized_at(&px, Some(floored), 90);
    let (_, at_floor_px, _) = optimized_at(&px, None, 70);
    assert_ne!(low_px, high_px);
    assert_eq!(high_px, at_floor_px, "written at the floor's quality");
}
