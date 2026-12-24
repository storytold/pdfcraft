use super::*;
use crate::{SourceKind, source_kind};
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
    from_comic(name, bytes, ImagePage::Image).map(|doc| widths(&doc)).map_err(|e| e.to_string())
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
    assert_eq!(source_kind("a.cbr", b"neither"), None);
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
    assert!(open("a.cbz", &cbz(&avif)).unwrap_err().contains("2.avif"));
    assert!(open("a.cbz", &cbz(&[("notes.txt", b"hello".to_vec())])).unwrap_err().contains("no page images"));

    let mut rar = write(&builder(ArchiveVersion::Rar50, &[("1.png", png(10)), ("2.png", png(20))]).store(true));
    let picture = png(20);
    let at = rar.windows(picture.len()).position(|w| w == picture).unwrap();
    rar[at + picture.len() / 2] ^= 0xFF;
    assert!(open("a.cbr", &rar).is_err(), "a page that fails its checksum");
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
    assert!(crate::from_images_with(&webp, ImageResolution::Embedded, ImagePage::Image).is_err());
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
