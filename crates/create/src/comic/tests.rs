use super::*;
use crate::{SourceKind, from_images, from_images_with, source_kind, tests::pcx_header, tests::phone_jpeg, tests::png_crc32, upright_image::DECODES};
use craft_image_codecs::{ChannelLayout, EncodeOptions, Format, Image, encode};
use craft_zip::{Compression, Writer};
use rars::{ArchiveVersion, Builder};

/// An image `width` pixels wide, so a page's width tells which image it shows.
fn picture(width: u32, format: Format) -> Vec<u8> {
    let data = (0..width * 40 * 3).map(|i| (i % 251) as u8).collect();
    encode(&Image::from_u8(width, 40, ChannelLayout::Rgb, data).unwrap(), format, &EncodeOptions::default()).unwrap()
}

fn png(width: u32) -> Vec<u8> {
    picture(width, Format::Png)
}

/// Pages out of order, as archives often list them, between files that aren't pages.
fn mixed_entries() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("Book/10.png", png(100)),
        ("Book/2.png", png(20)),
        ("ComicInfo.xml", b"<ComicInfo/>".to_vec()),
        ("Book/1.PNG", png(10)),
        ("Book/Thumbs.db", b"not a page".to_vec()),
        ("__MACOSX/Book/1.png", b"resource fork".to_vec()),
        ("Book/._1.png", b"resource fork".to_vec()),
    ]
}

fn cbz(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = Writer::new();
    for (name, data) in entries {
        zip.add(name, data, Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

fn builder(format: ArchiveVersion, entries: &[(&str, Vec<u8>)]) -> Builder {
    let mut rar = Builder::new(format);
    for (name, data) in entries {
        rar.add_bytes(name.as_bytes().to_vec(), data.clone(), None, None).unwrap();
    }
    rar
}

fn write(rar: &Builder) -> Vec<u8> {
    let file = std::env::temp_dir().join(format!("pdfcraft-comic-{}-{:?}.rar", std::process::id(), std::thread::current().id()));
    rar.write_to_path(&file, None).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    bytes
}

fn widths(doc: &Document) -> Vec<f64> {
    let tree = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let kids = doc.get(tree).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap().clone();
    kids.iter().map(|k| doc.resolve(k).as_dict().unwrap().get(b"MediaBox").unwrap().as_array().unwrap().get(2).unwrap().as_f64().unwrap()).collect()
}

fn open(name: &str, bytes: &[u8]) -> Result<Vec<f64>, String> {
    open_within(name, bytes, LIMITS)
}

fn open_within(name: &str, bytes: &[u8], most: Limits) -> Result<Vec<f64>, String> {
    convert(name, bytes, ImagePage::Image, most).map(|doc| widths(&doc)).map_err(|e| e.to_string())
}

#[test]
fn pages_come_in_name_order_without_the_files_that_are_not_pages() {
    assert_eq!(open("a.cbz", &cbz(&mixed_entries())).unwrap(), [10.0, 20.0, 100.0]);
}

#[test]
fn every_rar_generation_opens_solid_or_not() {
    use ArchiveVersion::{Rar15, Rar20, Rar29, Rar40, Rar50, Rar70};
    for format in [Rar15, Rar20, Rar29, Rar40, Rar50, Rar70] {
        for solid in [false, true] {
            let bytes = write(&builder(format, &mixed_entries()).solid(solid));
            assert_eq!(open("a.cbr", &bytes).unwrap(), [10.0, 20.0, 100.0], "{format:?}, solid: {solid}");
        }
    }
}

#[test]
fn the_bytes_tell_the_archive_type_not_the_extension() {
    let (zip, rar) = (cbz(&mixed_entries()), write(&builder(ArchiveVersion::Rar40, &mixed_entries())));
    assert_eq!(open("zip.cbr", &zip).unwrap(), open("rar.cbz", &rar).unwrap());
    for (name, bytes) in [("zip.cbr", &zip), ("rar.CBZ", &rar)] {
        assert_eq!(source_kind(name, bytes), Some(SourceKind::Comic), "{name}");
    }
    assert_eq!(source_kind("photos.zip", &zip), None, "only comics are claimed, not every archive");
}

/// Said as such, not as a damaged PDF, which is what a file of no known kind is opened as.
#[test]
fn a_comic_name_on_another_archive_says_so() {
    for bytes in [&b"7z\xBC\xAF\x27\x1C"[..], b""] {
        assert_eq!(source_kind("a.cbr", bytes), Some(SourceKind::Comic));
        assert!(open("a.cbr", bytes).unwrap_err().contains("ZIP or RAR"));
    }
}

/// A download that stops between two pages leaves a RAR that reads without an error.
#[test]
fn a_rar_that_is_cut_short_is_refused() {
    let entries = [("1.png", png(10)), ("2.png", png(20))];
    let rar = write(&builder(ArchiveVersion::Rar50, &entries).store(true));
    let second = rar.windows(20).position(|w| w == &entries[1].1[..20]).unwrap();
    let mut refused = 0;
    for end in second - 80..rar.len() {
        match open("a.cbr", &rar[..end]) {
            Ok(pages) => assert_eq!(pages, [10.0, 20.0], "cut at {end} of {}", rar.len()),
            Err(e) => refused += usize::from(e.contains("cut short")),
        }
    }
    assert!(refused > 0, "some cuts leave a readable archive with pages missing");
}

#[test]
fn folders_are_read_one_after_another() {
    let entries = [("Part 10/1.png", png(30)), ("Part 2/2.png", png(20)), ("Part 2/1.png", png(10)), ("cover.png", png(5))];
    assert_eq!(open("a.cbz", &cbz(&entries)).unwrap(), [5.0, 10.0, 20.0, 30.0]);
}

#[test]
fn webp_pages_open() {
    assert_eq!(open("a.cbz", &cbz(&[("1.webp", picture(12, Format::WebP))])).unwrap(), [12.0]);
}

/// A comic is never opened with pages missing: what is wrong is said, with the page's name.
#[test]
fn a_comic_with_a_page_that_cannot_be_read_is_refused() {
    let avif = [("1.png", png(10)), ("2.avif", b"\0\0\0\x20ftypavif".to_vec())];
    assert!(open("a.cbz", &cbz(&avif)).unwrap_err().starts_with("a.cbz: 2.avif: "), "both the comic and the page are named");
    assert!(open("a.cbz", &cbz(&[("notes.txt", b"hello".to_vec())])).unwrap_err().contains("no page images"));

    let mut rar = write(&builder(ArchiveVersion::Rar50, &[("1.png", png(10)), ("2.png", png(20))]).store(true));
    let picture = png(20);
    let at = rar.windows(picture.len()).position(|w| w == picture).unwrap();
    rar[at + picture.len() / 2] ^= 0xFF;
    assert!(open("a.cbr", &rar).unwrap_err().contains("2.png"), "a page that fails its checksum");
}

#[test]
fn one_volume_of_a_set_says_so() {
    let volumes =
        builder(ArchiveVersion::Rar50, &[("1.bmp", picture(90, Format::Bmp))]).store(true).volume_size(Some(4096)).build_volumes(None).unwrap();
    assert!(volumes.len() > 1);
    assert!(open("a.cbr", &volumes[0]).unwrap_err().contains("split over several files"));
}

/// The pages in a volume can all be whole while others are in the next one.
#[test]
fn a_volume_whose_own_pages_are_whole_is_refused_too() {
    let entries = [("1.png", png(10)), ("notes.txt", vec![7; 9000]), ("2.png", png(20))];
    let volumes = builder(ArchiveVersion::Rar50, &entries).store(true).volume_size(Some(4096)).build_volumes(None).unwrap();
    assert!(volumes.len() > 1);
    for (at, volume) in volumes.iter().enumerate() {
        assert!(open("a.cbr", volume).unwrap_err().contains("split over several files"), "volume {at}");
    }
    for format in [ArchiveVersion::Rar29, ArchiveVersion::Rar50] {
        let whole = builder(format, &entries).store(true).volume_size(Some(1 << 20)).build_volumes(None).unwrap();
        assert_eq!(whole.len(), 1);
        assert_eq!(open("a.cbr", &whole[0]).unwrap(), [10.0, 20.0], "{format:?}: a set of one volume is complete");
    }
}

/// `craft-zip` keeps one of two entries with one name, so a page would be lost.
#[test]
fn a_zip_with_two_files_of_one_name_is_refused() {
    let mut zip = cbz(&[("1.png", png(10)), ("2.png", png(20))]);
    while let Some(at) = zip.windows(5).position(|w| w == b"2.png") {
        zip[at] = b'1';
    }
    assert!(open("a.cbz", &zip).unwrap_err().contains("same name"));
}

#[test]
fn a_comic_that_starts_with_a_file_about_pdfs_is_still_a_comic() {
    let mut zip = Writer::new();
    zip.add("readme.txt", b"%PDF-1.7", Compression::Stored).unwrap();
    zip.add("1.png", &png(10), Compression::Stored).unwrap();
    assert_eq!(source_kind("a.cbz", &zip.finish().unwrap()), Some(SourceKind::Comic));
    assert_eq!(source_kind("a.cbz", b"%PDF-1.7"), Some(SourceKind::Pdf), "a PDF with a comic's name");
}

#[test]
fn webp_is_read_in_comics_only() {
    let webp = [("1.webp".to_string(), picture(12, Format::WebP))];
    assert!(from_images_with(&webp, ImageResolution::Embedded, ImagePage::Image).is_err());
}

/// `./2.png` is `2.png`: not hidden, and sorted by its name.
#[test]
fn a_name_that_starts_at_the_current_folder_is_not_hidden() {
    let entries = [("./2.png", png(20)), ("1.png", png(10)), ("./Extra/./3.png", png(30)), (".cache/4.png", png(40)), ("./._2.png", png(50))];
    for comic in [cbz(&entries), write(&builder(ArchiveVersion::Rar50, &entries))] {
        assert_eq!(open("a.cbz", &comic).unwrap(), [10.0, 20.0, 30.0]);
    }
}

/// `.hack` is a manga: only what archivers and file managers leave behind is left out.
#[test]
fn a_title_that_starts_with_a_dot_is_not_hidden() {
    let entries = [(".hack 01/2.png", png(20)), (".hack 01/1.png", png(10)), (".hack 01/.3.png", png(5)), (".hack 01/._1.png", png(50))];
    for comic in [cbz(&entries), write(&builder(ArchiveVersion::Rar50, &entries))] {
        assert_eq!(open("a.cbz", &comic).unwrap(), [5.0, 10.0, 20.0]);
    }
}

/// Nothing is written to disk under a page's name, so one from the root is as good as another.
#[test]
fn a_name_that_starts_with_a_slash_is_read() {
    let mut zip = cbz(&[("x2.png", png(20)), ("x1.png", png(10))]);
    for name in [b"x1.png", b"x2.png"] {
        while let Some(at) = zip.windows(6).position(|w| w == name) {
            zip[at] = b'/';
        }
    }
    let rar = renamed_rar(&[("x2.png", png(20)), ("1.png", png(10))], b"x2.png", b"/2.png");
    for comic in [zip, rar] {
        assert_eq!(open("a.cbz", &comic).unwrap(), [10.0, 20.0]);
    }
}

/// Old RARs store names in a code page they don't name. Two folders must not become one, or their
/// pages would be mixed.
#[test]
fn folders_in_an_old_code_page_stay_apart() {
    let mut rar = Builder::new(ArchiveVersion::Rar20);
    for (page, name) in [(1, &b"\x8a\x80/1.png"[..]), (3, b"\x8a\x81/1.png"), (2, b"\x8a\x80/2.png"), (4, b"\x8a\x81/2.png")] {
        rar.add_bytes(name.to_vec(), png(page * 10), None, None).unwrap();
    }
    assert_eq!(open("a.cbr", &write(&rar)).unwrap(), [10.0, 20.0, 30.0, 40.0]);

    // The first is "é" in UTF-8, the second is "é" in Latin-1.
    let mut rar = Builder::new(ArchiveVersion::Rar20);
    for (page, name) in [(1, &b"\xc3\xa9/1.png"[..]), (3, b"\xe9/1.png"), (2, b"\xc3\xa9/2.png"), (4, b"\xe9/2.png")] {
        rar.add_bytes(name.to_vec(), png(page * 10), None, None).unwrap();
    }
    assert_eq!(open("a.cbr", &write(&rar)).unwrap(), [10.0, 20.0, 30.0, 40.0]);
}

/// A RAR 5 of `entries` whose name `from` is changed to `to`, which the RAR writer may refuse. The
/// header's checksum, before its one-byte size, covers the name too.
fn renamed_rar(entries: &[(&str, Vec<u8>)], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut rar = write(&builder(ArchiveVersion::Rar50, entries));
    let name = rar.windows(from.len()).position(|w| w == from).unwrap();
    let header = |rar: &[u8], at: usize| at + 4..at + 5 + usize::from(rar[at + 4]);
    let at = (8..name).rev().find(|&at| rar.get(header(&rar, at)).is_some_and(|h| png_crc32(h).to_le_bytes() == rar[at..at + 4])).unwrap();
    rar[name..name + from.len()].copy_from_slice(to);
    let sum = png_crc32(&rar[header(&rar, at)]).to_le_bytes();
    rar[at..at + 4].copy_from_slice(&sum);
    rar
}

#[test]
fn a_page_whose_name_leaves_the_archive_is_not_skipped() {
    let mut zip = cbz(&[("1.png", png(10)), ("xx/2.png", png(20))]);
    while let Some(at) = zip.windows(8).position(|w| w == b"xx/2.png") {
        zip[at..at + 2].copy_from_slice(b"..");
    }
    let rar = renamed_rar(&[("1.png", png(10)), ("xx/2.png", png(20))], b"xx/2.png", b"../2.png");
    for comic in [zip, rar] {
        let error = open("a.cbz", &comic).unwrap_err();
        assert!(error.contains("../2.png"), "{error}");
    }
}

/// WinRAR can save identical files as references, and links have no data of their own.
#[test]
fn a_rar_page_that_is_only_a_link_is_refused() {
    let mut rar = builder(ArchiveVersion::Rar50, &[("1.png", png(10))]);
    rar.add_unix_symlink(b"notes.txt".to_vec(), b"1.png".to_vec(), false, None, None).unwrap();
    assert_eq!(open("a.cbr", &write(&rar)).unwrap(), [10.0], "a link that isn't a page is left out");
    rar.add_unix_symlink(b"2.png".to_vec(), b"1.png".to_vec(), false, None, None).unwrap();
    let error = open("a.cbr", &write(&rar)).unwrap_err();
    assert!(error.contains("2.png") && error.contains("link"), "{error}");
}

/// The link is made by hand: `craft-zip` writes none.
#[test]
fn a_zip_page_that_is_only_a_link_is_refused() {
    let mut zip = cbz(&[("1.png", png(10)), ("2.png", b"1.png".to_vec())]);
    let entry = zip.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
    zip[entry + 5] = 3; // made on Unix, so the file's mode follows
    zip[entry + 38..entry + 42].copy_from_slice(&(0o120_777_u32 << 16).to_le_bytes());
    let error = open("a.cbz", &zip).unwrap_err();
    assert!(error.contains("2.png") && error.contains("link"), "{error}");
}

/// A TIFF with `pages` pages 8 pixels wide; `kind` is each one's NewSubfileType (1: a thumbnail).
fn tiff(pages: usize, kind: u32) -> Vec<u8> {
    use craft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags};
    let ifds: Vec<_> = (0..pages)
        .map(|_| {
            let mut ifd = IfdBuilder::new()
                .with(tags::NEW_SUBFILE_TYPE, Value::Long(vec![kind]))
                .with(tags::IMAGE_WIDTH, Value::Long(vec![8]))
                .with(tags::IMAGE_LENGTH, Value::Long(vec![1]))
                .with(tags::BITS_PER_SAMPLE, Value::Short(vec![8]))
                .with(tags::COMPRESSION, Value::Short(vec![1]))
                .with(tags::PHOTOMETRIC, Value::Short(vec![1]))
                .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![1]));
            ifd.set_image(ImageData::Strips { rows_per_strip: 1, strips: vec![vec![9; 8]] });
            ifd
        })
        .collect();
    TiffWriter::new(ByteOrder::Little, false).write(&ifds).unwrap()
}

/// The last page of `tiff` points on to a directory past the end of the file.
fn with_a_lost_page(mut tiff: Vec<u8>) -> Vec<u8> {
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
    let mut next = 4;
    while u32_at(&tiff, next) != 0 {
        let ifd = u32_at(&tiff, next);
        next = ifd + 2 + 12 * usize::from(u16::from_le_bytes([tiff[ifd], tiff[ifd + 1]]));
    }
    tiff[next..next + 4].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
    tiff
}

#[test]
fn a_tiff_with_pages_that_cannot_be_read_refuses_the_comic() {
    assert_eq!(open("a.cbz", &cbz(&[("1.tif", tiff(2, 0))])).unwrap(), [8.0, 8.0]);
    for broken in [with_a_lost_page(tiff(1, 0)), with_a_lost_page(tiff(2, 0)), tiff(1, 1)] {
        assert!(open("a.cbz", &cbz(&[("1.png", png(10)), ("2.tif", broken)])).unwrap_err().contains("2.tif"));
    }
    let alone = [("2.tif".to_string(), with_a_lost_page(tiff(2, 0)))];
    assert!(from_images(&alone).is_ok(), "a TIFF by itself opens with the pages it has, as before");
}

/// Decoders fill in what is missing, or refuse: a comic never shows half a page.
#[test]
fn a_page_that_is_cut_short_refuses_the_comic() {
    let lossy = EncodeOptions { webp_lossless: false, ..Default::default() };
    let drawing = Image::from_u8(64, 64, ChannelLayout::Rgb, (0..64 * 64 * 3).map(|i: u32| (i.wrapping_mul(i) >> 3) as u8).collect()).unwrap();
    let mut pages = vec![("2.webp", encode(&drawing, Format::WebP, &lossy).unwrap())];
    for (name, format) in [("2.png", Format::Png), ("2.gif", Format::Gif), ("2.bmp", Format::Bmp), ("2.webp", Format::WebP)] {
        pages.push((name, encode(&drawing, format, &EncodeOptions::default()).unwrap()));
    }
    pages.push(("2.pcx", [pcx_header(5, 8, 3, 64, 64, 64), vec![0x55; 64 * 64 * 3]].concat()));
    for (name, whole) in pages {
        assert_eq!(open("a.cbz", &cbz(&[(name, whole.clone())])).unwrap(), [64.0], "{name}");
        let cut = whole[..whole.len() * 2 / 3].to_vec();
        let opened = open("a.cbz", &cbz(&[("1.png", png(10)), (name, cut)]));
        assert!(opened.as_ref().is_err_and(|e| e.contains(name)), "{name}: {opened:?}");
    }

    // One of the two strips of a TIFF page lies past the end of the file.
    use craft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags};
    let mut ifd = IfdBuilder::new()
        .with(tags::IMAGE_WIDTH, Value::Long(vec![8]))
        .with(tags::IMAGE_LENGTH, Value::Long(vec![2]))
        .with(tags::BITS_PER_SAMPLE, Value::Short(vec![8]))
        .with(tags::COMPRESSION, Value::Short(vec![1]))
        .with(tags::PHOTOMETRIC, Value::Short(vec![1]))
        .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![1]));
    ifd.set_image(ImageData::Strips { rows_per_strip: 1, strips: vec![vec![9; 8], vec![7; 8]] });
    let mut tiff = TiffWriter::new(ByteOrder::Little, false).write(&[ifd]).unwrap();
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(open("a.cbz", &cbz(&[("1.tif", tiff.clone())])).unwrap(), [8.0]);
    let entry = (u32_at(&tiff, 4) + 2..tiff.len()).step_by(12).find(|&at| tiff[at..at + 2] == 273u16.to_le_bytes()).unwrap();
    let second_strip = u32_at(&tiff, entry + 8) + 4;
    tiff[second_strip..second_strip + 4].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
    let error = open("a.cbz", &cbz(&[("1.tif", tiff.clone())])).unwrap_err();
    assert!(error.contains("1.tif") && error.contains("cut short"), "{error}");
    assert!(from_images(&[("1.tif".into(), tiff)]).is_ok(), "a TIFF by itself opens with what it has, as before");
}

#[test]
fn jpegs_open_under_their_other_extensions() {
    let entries = [("1.jpg", picture(10, Format::Jpeg)), ("2.jfif", picture(20, Format::Jpeg)), ("3.JPE", picture(30, Format::Jpeg))];
    assert_eq!(open("a.cbz", &cbz(&entries)).unwrap().len(), 3);
}

/// Every image extension the codecs know counts as a page: read when Create can, else refused.
#[test]
fn an_image_under_a_rarer_extension_is_not_skipped() {
    let bmp = [("1.png", png(10)), ("2.dib", picture(20, Format::Bmp)), ("folder.ico", b"an icon is no page".to_vec()), ("Vol.1/png", vec![])];
    assert_eq!(open("a.cbz", &cbz(&bmp)).unwrap(), [10.0, 20.0]);
    for page in ["2.tga", "2.hif", "2.j2c", "2.psd", "2.jxr"] {
        let error = open("a.cbz", &cbz(&[("1.png", png(10)), (page, b"not one Create reads".to_vec())])).unwrap_err();
        assert!(error.contains(page) && error.contains("WebP"), "{error}");
    }
}

#[test]
fn a_webp_page_keeps_its_colour_profile() {
    let mut image = Image::from_u8(12, 1, ChannelLayout::Rgb, (0..36).map(|i| i * 7).collect()).unwrap();
    image.icc = profile(128, 0);
    for webp_lossless in [true, false] {
        let webp = encode(&image, Format::WebP, &EncodeOptions { webp_lossless, ..Default::default() }).unwrap();
        let doc = from_comic("a.cbz", &cbz(&[("1.webp", webp)]), ImagePage::Image).unwrap();
        let pdf = pdfcraft_cos::write_full(&doc, &Default::default()).unwrap();
        assert!(pdf.windows(8).any(|w| w == b"ICCBased"), "the page's colour space is the file's profile, lossless: {webp_lossless}");
    }
}

/// Repacked without loss, a lossy page takes many times its size, and seconds.
#[test]
fn a_lossy_webp_page_becomes_a_jpeg_and_others_keep_every_pixel() {
    let made = |layout, samples: Vec<u8>, webp_lossless| {
        let webp = encode(&Image::from_u8(8, 8, layout, samples).unwrap(), Format::WebP, &EncodeOptions { webp_lossless, ..Default::default() });
        let doc = from_comic("a.cbz", &cbz(&[("1.webp", webp.unwrap())]), ImagePage::Image).unwrap();
        assert_eq!(widths(&doc), [8.0]);
        let pdf = pdfcraft_cos::write_full(&doc, &Default::default()).unwrap();
        [&b"/DCTDecode"[..], b"/SMask"].map(|key| pdf.windows(key.len()).any(|w| w == key))
    };
    let colours = |channels: u8| (0..64 * u16::from(channels)).map(|i| (i * 3) as u8).collect::<Vec<_>>();
    assert_eq!(made(ChannelLayout::Rgb, colours(3), false), [true, false], "lossy");
    assert_eq!(made(ChannelLayout::Rgb, colours(3), true), [false, false], "lossless");
    assert_eq!(made(ChannelLayout::Rgba, colours(4), false), [false, true], "lossy, with transparency");
}

fn profile(len: usize, last: u8) -> Option<Vec<u8>> {
    let mut profile = vec![0; len];
    profile[16..20].copy_from_slice(b"RGB ");
    profile[36..40].copy_from_slice(b"acsp");
    profile[len - 1] = last;
    Some(profile)
}

/// A few megabytes can hold thousands of pages that each unpack to a gigabyte.
#[test]
fn a_comic_that_takes_too_much_is_refused() {
    let read = |entries: &[(&str, Vec<u8>)], most| open_within("a.cbz", &cbz(entries), most);
    let refused = |entries: &[(&str, Vec<u8>)], most| read(entries, most).unwrap_err().contains("too large to convert");

    let entries = [("1.png", png(10)), ("2.png", png(20)), ("3.jpg", picture(9000, Format::Jpeg))];
    assert_eq!(read(&entries, Limits { pixels: 1200, ..LIMITS }).unwrap().len(), 3, "a JPEG embedded as it is doesn't count");
    assert!(refused(&entries, Limits { pixels: 1199, ..LIMITS }));
    let sideways = [("1.jpg", phone_jpeg(6, 72))];
    assert_eq!(read(&sideways, Limits { pixels: 1200, ..LIMITS }).unwrap().len(), 1);
    assert!(refused(&sideways, Limits { pixels: 1199, ..LIMITS }), "20×60 pixels turned and compressed again");

    // Rows that repeat further apart than Deflate looks back: small as a PNG, large in the PDF.
    let mut seed = 1u32;
    let row: Vec<u8> = std::iter::repeat_with(|| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    })
    .take(12_000 * 3)
    .collect();
    let rows = encode(&Image::from_u8(12_000, 40, ChannelLayout::Rgb, row.repeat(40)).unwrap(), Format::Png, &EncodeOptions::default()).unwrap();
    assert!(rows.len() < 400_000, "{} bytes", rows.len());
    let rows = [("1.png", rows)];
    assert!(refused(&rows, Limits { total_bytes: 1_000_000, ..LIMITS }));
    assert!(read(&rows, Limits { total_bytes: 2_000_000, ..LIMITS }).is_ok());
    let plain = encode(&Image::from_u8(800, 800, ChannelLayout::Rgb, vec![200; 1_920_000]).unwrap(), Format::Png, &EncodeOptions::default()).unwrap();
    let then_plain = [rows[0].clone(), ("2.png", plain)];
    assert!(read(&then_plain, Limits { total_bytes: 2_000_000, ..LIMITS }).is_ok(), "1.92 MB of pixels take next to nothing in the PDF");

    let listed = [("1.png", b"no picture".repeat(400)), ("2.png", b"no picture".repeat(400))];
    assert!(refused(&listed, Limits { total_bytes: 7_999, ..LIMITS }), "before the first page is read");
    assert!(refused(&listed, Limits { page_bytes: 3_999, ..LIMITS }));

    let pages = [("1.png", png(10)), ("2.tif", tiff(3, 0)), ("3.png", png(20))];
    assert!(read(&pages, Limits { pages: 5, ..LIMITS }).is_ok());
    for pages_allowed in [3, 4] {
        assert!(refused(&pages, Limits { pages: pages_allowed, ..LIMITS }), "5 pages in 3 files, {pages_allowed} allowed");
    }
    let mut scan = tiff(2, 0);
    let second = scan.windows(4).rposition(|w| w == [0xFE, 0, 4, 0]).unwrap() + 8;
    scan[second] = 1;
    let with_a_thumbnail = [("1.png", png(10)), ("2.tif", scan)];
    assert_eq!(read(&with_a_thumbnail, Limits { pages: 2, ..LIMITS }).unwrap().len(), 2, "a thumbnail is no page");

    let tagged = |last| {
        let mut image = Image::from_u8(2, 1, ChannelLayout::Rgb, vec![1, 2, 3, 4, 5, 6]).unwrap();
        image.icc = profile(100_000, last);
        encode(&image, Format::Png, &EncodeOptions::default()).unwrap()
    };
    let most = Limits { total_bytes: 150_000, ..LIMITS };
    assert!(read(&[("1.png", tagged(1)), ("2.png", tagged(1))], most).is_ok(), "one profile, kept once");
    assert!(refused(&[("1.png", tagged(1)), ("2.png", tagged(2))], most), "two profiles");
    assert!(refused(&[("1.png", tagged(1))], Limits { pixels: 50_000, ..LIMITS }), "unpacking a profile is work too");
}

/// What a page unpacks to is told by its header, so nothing is unpacked that will not fit. Most of
/// these pages are damaged: a refusal for their size shows that they were not decoded first.
#[test]
fn a_page_that_would_not_fit_is_refused_before_it_is_decoded() {
    let refused = |page: (&str, &[u8]), most| {
        let error = open_within("a.cbz", &cbz(&[(page.0, page.1.to_vec())]), most).unwrap_err();
        assert!(error.contains(page.0), "{error}");
        error.contains("too large to convert")
    };
    let drawing = Image::from_u8(1000, 1000, ChannelLayout::Rgb, (0..3_000_000u32).map(|i| (i % 251) as u8).collect()).unwrap();
    let lossy = EncodeOptions { webp_lossless: false, ..Default::default() };
    let pages = [
        ("1.png", encode(&drawing, Format::Png, &EncodeOptions::default()).unwrap()),
        ("1.bmp", encode(&drawing, Format::Bmp, &EncodeOptions::default()).unwrap()),
        ("1.webp", encode(&drawing, Format::WebP, &lossy).unwrap()),
        ("1.pcx", [pcx_header(5, 8, 3, 1000, 1000, 1000), vec![0x55; 3_000_000]].concat()),
    ];
    for (name, whole) in &pages {
        let half = (*name, &whole[..whole.len() / 2]);
        assert!(refused(half, Limits { total_bytes: 2_999_999, ..LIMITS }), "{name}");
        assert!(refused(half, Limits { pixels: 999_999, ..LIMITS }), "{name}");
        assert!(!refused(half, LIMITS), "{name}");
    }

    // Three pages of 1.28 million gray pixels, packed 64 to 1.
    use craft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags};
    let mut ifd = IfdBuilder::new()
        .with(tags::IMAGE_WIDTH, Value::Long(vec![1280]))
        .with(tags::IMAGE_LENGTH, Value::Long(vec![1000]))
        .with(tags::BITS_PER_SAMPLE, Value::Short(vec![8]))
        .with(tags::COMPRESSION, Value::Short(vec![32773]))
        .with(tags::PHOTOMETRIC, Value::Short(vec![1]))
        .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![1]));
    ifd.set_image(ImageData::Strips { rows_per_strip: 1000, strips: vec![[0x81, 9].repeat(10_000)] });
    let tiff = TiffWriter::new(ByteOrder::Little, false).write(&[ifd.clone(), ifd.clone(), ifd]).unwrap();
    assert_eq!(open("a.cbz", &cbz(&[("1.tif", tiff.clone())])).unwrap().len(), 3);
    // With the pixels of one page past the end of the file.
    let strips: Vec<_> = tiff.windows(4).enumerate().filter(|(_, w)| *w == [0x11, 1, 4, 0]).map(|(at, _)| at + 8).collect();
    let without = |page: usize| {
        let mut tiff = tiff.clone();
        tiff[strips[page]..strips[page] + 4].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
        tiff
    };
    let (first, last) = (without(0), without(2));
    assert!(refused(("1.tif", &first), Limits { total_bytes: 1_279_999, ..LIMITS }), "one page, by its directory");
    assert!(refused(("1.tif", &first), Limits { pixels: 3_839_999, ..LIMITS }), "all pages, by their directories");
    assert!(!refused(("1.tif", &first), LIMITS));
    assert!(refused(("1.tif", &last), Limits { total_bytes: 2_559_999, ..LIMITS }), "two decoded pages, before the third");
    assert!(!refused(("1.tif", &last), LIMITS));

    // A damaged photo is embedded as it is, so this one is whole and the decoder's calls are counted.
    let sideways = phone_jpeg(6, 72);
    DECODES.set(0);
    assert!(refused(("1.jpg", &sideways), Limits { pixels: 1199, ..LIMITS }), "20×60 pixels");
    assert_eq!(DECODES.get(), 0);
    assert_eq!(open("a.cbz", &cbz(&[("1.jpg", sideways)])).unwrap(), [20.0]);
    assert_eq!(DECODES.get(), 1);
}

/// Only the pages count towards the limits, except in a solid RAR, where each needs the files before.
#[test]
fn a_large_file_that_is_not_a_page_does_not_count_as_one() {
    let entries = [("1.png", png(10)), ("extras.pdf", vec![7; 10_000]), ("2.png", png(20))];
    let most = Limits { page_bytes: 5_000, total_bytes: 20_000, ..LIMITS };
    for comic in [cbz(&entries), write(&builder(ArchiveVersion::Rar50, &entries))] {
        assert_eq!(open_within("a.cbz", &comic, most).unwrap(), [10.0, 20.0]);
    }
    let solid = write(&builder(ArchiveVersion::Rar50, &entries).solid(true));
    assert!(open_within("a.cbr", &solid, most).unwrap_err().contains("extras.pdf"));
}

/// The encryption bit is set by hand: `craft-zip` writes no protected archives.
#[test]
fn a_zip_with_a_password_says_so() {
    let mut zip = cbz(&[("1.png", png(10))]);
    for (header, flags) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
        let at = zip.windows(4).position(|w| w == header).unwrap();
        zip[at + flags] |= 1;
    }
    let error = open("a.cbz", &zip).unwrap_err();
    assert!(error.contains("Password required"), "{error}");
}

/// With its file names encrypted, a RAR ends in noise after one readable header.
#[test]
fn a_comic_with_encrypted_file_names_says_it_has_a_password() {
    let mut rar4 = b"Rar!\x1a\x07\x00\xce\x99\x73\x80\x00\x0d\x00".to_vec();
    rar4.extend([0; 64]);
    let mut rar5 = b"Rar!\x1a\x07\x01\x00\x0f\x3b\x2c\x9e\x15\x04\x00\x00\x00\x0f".to_vec();
    rar5.extend([0; 64]);
    for bytes in [rar4, rar5] {
        assert!(open("a.cbr", &bytes).unwrap_err().contains("protected with a password"));
    }
}

/// A comic cut short or with any byte changed is an error or a document, never a panic.
#[test]
fn damaged_comics_never_panic() {
    for (name, whole) in [
        ("a.cbz", cbz(&mixed_entries())),
        ("a.cbr", write(&builder(ArchiveVersion::Rar29, &mixed_entries()).solid(true))),
        ("a.cbr", write(&builder(ArchiveVersion::Rar50, &mixed_entries()))),
    ] {
        for at in (0..whole.len()).step_by(whole.len().div_ceil(150)) {
            let _ = open(name, &whole[..at]);
            let mut damaged = whole.clone();
            damaged[at] ^= 0x55;
            let _ = open(name, &damaged);
        }
    }
}
