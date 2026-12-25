//! Comic book archives: a CBZ is a ZIP and a CBR is a RAR holding one image per page. Neither has
//! a page list; readers show the images in the order of their names, numbers compared by value.
//!
//! The archive is told by its first bytes, not its extension: many `.cbr` files are ZIPs and some
//! `.cbz` files are RARs. Nothing is written to disk, so an entry's name is only sorted and shown.
//!
//! Sources: PKWARE APPNOTE.TXT (ZIP signatures), RARLAB's RAR 5.0 archive format note (RAR
//! signatures). ZIP is read by `craft-zip` and RAR by the `rars` crate.

use craft_docpath::names::natural_cmp;
use std::cmp::Ordering;

use crate::{CreateError, IMAGE_EXTENSIONS, ImagePage, ImageResolution, image_pages, set_title};
use pdfcraft_cos::Document;

/// File extensions of the comic book archives Create converts to PDF.
pub const COMIC_EXTENSIONS: [&str; 2] = ["cbz", "cbr"];

/// Most entries an archive may list, pages or not.
const MAX_ENTRIES: u64 = 20_000;
/// Largest page image, unpacked.
const MAX_PAGE_BYTES: u64 = 128 << 20;
/// Most bytes the pages of one archive may unpack to together.
const MAX_TOTAL_BYTES: u64 = 1 << 30;
/// Most memory the RAR decoder may work in: its dictionary, or a RAR 3 PPMd model (up to 256 MiB).
const MAX_RAR_WORKSPACE: u64 = 512 << 20;

/// Page images Create reads in a comic besides [`IMAGE_EXTENSIONS`]: WebP, and other names of JPEG.
const MORE_IMAGES: [&str; 4] = ["webp", "jfif", "jpe", "jif"];
/// Page images some comics hold that Create can't read. They count as pages, so a comic with one
/// is refused with its name rather than opened with pages missing.
const UNREADABLE_IMAGES: [&str; 5] = ["avif", "heic", "heif", "jxl", "svg"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Container {
    Zip,
    Rar,
}

fn container(bytes: &[u8]) -> Option<Container> {
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        Some(Container::Zip)
    } else if bytes.starts_with(b"Rar!\x1a\x07") {
        Some(Container::Rar)
    } else {
        None
    }
}

fn extension(name: &str) -> Option<String> {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
}

/// Whether `bytes` named `name` is a comic book archive: a `.cbz` or `.cbr` name on a ZIP or RAR,
/// in either pairing.
pub(crate) fn is_comic(name: &str, bytes: &[u8]) -> bool {
    extension(name).is_some_and(|e| COMIC_EXTENSIONS.contains(&e.as_str())) && container(bytes).is_some()
}

/// The folders and the file name of an entry, without the `.` some archivers start names with.
fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".")
}

/// Whether an entry is a page: an image by its extension, not in a macOS resource folder and not
/// hidden (`._001.jpg` is a resource fork, not a picture). `..` hides nothing: such a page is refused.
fn is_page(path: &str) -> bool {
    !parts(path).any(|p| (p.starts_with('.') && p != "..") || p == "__MACOSX")
        && extension(path).is_some_and(|e| [&IMAGE_EXTENSIONS[..], &MORE_IMAGES, &UNREADABLE_IMAGES].iter().any(|known| known.contains(&e.as_str())))
}

/// The refusal of a page whose name leads out of the archive (`../1.jpg`), which no comic has.
fn unsafe_name(name: &str, page: &str) -> CreateError {
    CreateError::Invalid(format!("{name}: the page {page} has an unsafe name"))
}

/// Reading order: folder by folder, each name as people sort it (`2.jpg` before `10.jpg`).
fn reading_order(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (parts(a), parts(b));
    loop {
        match (x.next(), y.next()) {
            (Some(p), Some(q)) => match natural_cmp(p, q) {
                Ordering::Equal => {}
                order => return order,
            },
            (p, q) => return p.is_some().cmp(&q.is_some()),
        }
    }
}

/// The page images of a comic, in reading order, each with its name in the archive.
fn pages(name: &str, bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, CreateError> {
    let mut pages = match container(bytes) {
        Some(Container::Zip) => zip_pages(name, bytes)?,
        Some(Container::Rar) => rar_pages(name, bytes)?,
        None => return Err(CreateError::Invalid(format!("{name}: this isn't a comic book archive"))),
    };
    if pages.is_empty() {
        return Err(CreateError::Invalid(format!("{name}: the comic has no page images")));
    }
    pages.sort_by(|(a, _), (b, _)| reading_order(a, b));
    Ok(pages)
}

fn zip_pages(name: &str, bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, CreateError> {
    let bad = |e: craft_zip::Error| CreateError::Invalid(format!("{name}: {e}"));
    let limits = craft_zip::Limits { max_entries: MAX_ENTRIES, max_total_bytes: MAX_TOTAL_BYTES };
    let mut archive = craft_zip::Archive::open(bytes, limits).map_err(bad)?;
    // `craft-zip` keeps one entry per name, so the other page would be lost.
    if archive.has_duplicate_names() {
        return Err(CreateError::Invalid(format!("{name}: the comic holds two files with the same name")));
    }
    let mut out = Vec::new();
    for index in 0..archive.len() {
        let Some(page) = archive.raw_entry_name(index).map_err(bad)? else { continue };
        if !is_page(&page) || archive.entry_is_dir(index).map_err(bad)? == Some(true) {
            continue;
        }
        // `None` is a name [`craft_zip::has_traversal_component`] finds unsafe.
        let data = archive.read_index(index, MAX_PAGE_BYTES).map_err(bad)?.ok_or_else(|| unsafe_name(name, &page))?;
        out.push((page, data));
    }
    Ok(out)
}

fn rar_pages(name: &str, bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, CreateError> {
    let bad = |e: rars::Error| CreateError::Invalid(format!("{name}: {e}"));
    let protected = || CreateError::Invalid(format!("{name}: the comic is protected with a password, which PdfCraft can't open yet"));
    let options = rars::ArchiveReadOptions::new()
        .with_max_header_count(MAX_ENTRIES)
        .with_max_member_output_bytes(MAX_PAGE_BYTES)
        .with_max_total_output_bytes(MAX_TOTAL_BYTES)
        .with_max_rar50_dictionary_bytes(MAX_RAR_WORKSPACE)
        .with_max_reader_workspace_bytes(MAX_RAR_WORKSPACE);
    // An archive with encrypted file names can't even be listed; `rars` is built without decryption.
    let archive = rars::ArchiveReader::read_with_options(bytes, options).map_err(|e| match e {
        rars::Error::FeatureDisabled { feature: "encryption", .. } => protected(),
        e if matches!(e.kind(), rars::ErrorKind::PasswordRequired) => protected(),
        e => bad(e),
    })?;
    // A volume's own pages can all be whole, so the archive is asked too. A set of one volume is complete.
    let one_of_several = archive.is_volume() && !(archive.is_first_volume() == Some(true) && archive.has_next_volume() == Some(false));
    if one_of_several || archive.members().any(|m| m.meta.is_split_before || m.meta.is_split_after) {
        return Err(CreateError::Invalid(format!("{name}: the comic is split over several files, and this is only one of them")));
    }
    let mut names = std::collections::BTreeMap::new();
    for (index, member) in archive.members().enumerate() {
        let page = member.meta.name_lossy();
        if !is_page(&page) || member.meta.is_directory {
            continue;
        }
        if craft_zip::has_traversal_component(&page) {
            return Err(unsafe_name(name, &page));
        }
        if !member.meta.has_payload() {
            return Err(CreateError::Invalid(format!("{name}: the page {page} is only a link to another file, which PdfCraft can't follow")));
        }
        if member.meta.is_encrypted {
            return Err(protected());
        }
        names.insert(index, page);
    }
    // One pass in archive order: a solid archive's pages each need the ones before them.
    let wanted: Vec<usize> = names.keys().copied().collect();
    let mut out = Vec::with_capacity(wanted.len());
    for item in archive.read_members_iter(&wanted, options).map_err(bad)? {
        let (index, data) = item.map_err(bad)?;
        if let Some(page) = names.remove(&index) {
            out.push((page, data));
        }
    }
    match names.into_values().next() {
        Some(page) => Err(CreateError::Invalid(format!("{name}: the page {page} can't be read"))),
        None => Ok(out),
    }
}

/// A PDF with one page per image of the comic book archive `bytes`, in reading order, titled after
/// the file. A page that can't be read refuses the whole comic, naming the page. The picture data of
/// a JPEG or JPEG 2000 is embedded as it is, not decoded, so damage inside it isn't noticed here.
pub fn from_comic(name: &str, bytes: &[u8], page: ImagePage) -> Result<Document, CreateError> {
    let mut doc = image_pages(&pages(name, bytes)?, ImageResolution::Embedded, page, true)?;
    set_title(&mut doc, name.rsplit_once('.').map_or(name, |(stem, _)| stem));
    Ok(doc)
}

#[cfg(test)]
mod tests;
