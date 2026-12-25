//! Comic book archives: a CBZ is a ZIP and a CBR is a RAR holding one image per page. Neither has
//! a page list; readers show the images in the order of their names, numbers compared by value.
//!
//! The archive is told by its first bytes, not its extension: many `.cbr` files are ZIPs and some
//! `.cbz` files are RARs. Nothing is written to disk, so an entry's name is only sorted and shown.
//!
//! Sources: PKWARE APPNOTE.TXT (ZIP signatures), RARLAB's RAR 5.0 archive format note (RAR
//! signatures). ZIP is read by `craft-zip` and RAR by the `rars` crate.

use craft_docpath::names::natural_cmp;
use craft_image_codecs::Format;
use std::cmp::Ordering;

use crate::{CreateError, ImagePage, ImageResolution, TOO_LARGE, image_pages, set_title};
use pdfcraft_cos::Document;

/// File extensions of the comic book archives Create converts to PDF.
pub const COMIC_EXTENSIONS: [&str; 2] = ["cbz", "cbr"];

/// What a comic may take. An archive of a few MB can ask for terabytes of memory or days of work.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Entries in the archive, pages or not.
    entries: u64,
    /// Pages of the PDF, of which one TIFF can make thousands.
    pub(crate) pages: usize,
    /// One page image, unpacked.
    page_bytes: u64,
    /// All page images, unpacked, and as much again for what is made of them, which the PDF holds
    /// twice while it is written. And once more for the pixels of one image, or of all pages of one
    /// TIFF, which are in memory together: not what the PDF has left, as most take far less in it.
    pub(crate) total_bytes: u64,
    /// The pixels that are compressed again: of all pages but JPEG and JPEG 2000 ones that are
    /// embedded as they are.
    pub(crate) pixels: u64,
}

impl Limits {
    /// What is left of them after `pages` pages and `pixels` pixels.
    pub(crate) fn less(self, pages: usize, pixels: u64) -> Self {
        Self { pages: self.pages.saturating_sub(pages), pixels: self.pixels.saturating_sub(pixels), ..self }
    }
}

/// 600 pages of 3000×4500 pixels, or what a browser tab can bear: it has 4 GiB for everything and
/// stands still meanwhile.
const LIMITS: Limits = if cfg!(target_pointer_width = "32") {
    Limits { entries: 20_000, pages: 20_000, page_bytes: 128 << 20, total_bytes: 256 << 20, pixels: 500_000_000 }
} else {
    Limits { entries: 20_000, pages: 20_000, page_bytes: 128 << 20, total_bytes: 1 << 30, pixels: 8_100_000_000 }
};
/// Most memory the RAR decoder may work in: its dictionary, or a RAR 3 PPMd model (up to 256 MiB).
const MAX_RAR_WORKSPACE: u64 = 512 << 20;

/// Image extensions besides the ones `craft-image-codecs` knows.
const MORE_IMAGES: [&str; 11] = ["avifs", "hdp", "heics", "jif", "jpc", "jxr", "pjp", "pjpeg", "psd", "svg", "wdp"];
/// Folders of thumbnails and resource forks that file managers and archivers leave behind.
const JUNK_FOLDERS: [&str; 3] = ["__MACOSX", ".cache", ".thumbnails"];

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

/// Whether `name` is a comic's: `.cbz` or `.cbr`.
pub(crate) fn has_comic_name(name: &str) -> bool {
    extension(name).is_some_and(|e| COMIC_EXTENSIONS.contains(&e.as_str()))
}

/// Whether `bytes` named `name` is a comic book archive: a `.cbz` or `.cbr` name on a ZIP or RAR,
/// in either pairing.
pub(crate) fn is_comic(name: &str, bytes: &[u8]) -> bool {
    has_comic_name(name) && container(bytes).is_some()
}

/// The folders and the file name of an entry, without the `.` some archivers start names with.
fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".")
}

/// Whether an entry is a page: an image by its extension, whether or not Create can read it, so that
/// a comic is refused rather than opened with that page missing. Resource forks (`._001.jpg`) and
/// [`JUNK_FOLDERS`] are left out; other names with a leading dot are not, as titles have one (`.hack`).
fn is_page(path: &str) -> bool {
    !parts(path).any(|p| p.starts_with("._") || JUNK_FOLDERS.contains(&p))
        && parts(path)
            .last()
            .and_then(extension)
            .is_some_and(|e| craft_image_codecs::from_extension(&e).is_some_and(|f| f != Format::Ico) || MORE_IMAGES.contains(&e.as_str()))
}

/// Whether a name leads out of the archive (`../1.jpg`), which no comic's does. One from the root
/// (`/1.jpg`) is harmless: nothing is written to disk under it.
fn leads_out(page: &str) -> bool {
    craft_zip::has_traversal_component(page.trim_start_matches(['/', '\\']))
}

fn unsafe_name(name: &str, page: &str) -> CreateError {
    CreateError::Invalid(format!("{name}: the page {page} has an unsafe name"))
}

fn only_a_link(name: &str, page: &str) -> CreateError {
    CreateError::Invalid(format!("{name}: the page {page} is only a link to another file, which PdfCraft can't follow"))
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

/// A page image and its name in the archive.
type Page = (String, Vec<u8>);

/// The page images of a comic, in reading order. They can take a gigabyte, so each is to be dropped
/// before the next; a ZIP's are read only as their turn comes.
fn pages<'a>(name: &'a str, bytes: &'a [u8], most: Limits) -> Result<Box<dyn Iterator<Item = Result<Page, CreateError>> + 'a>, CreateError> {
    match container(bytes) {
        Some(Container::Zip) => zip_pages(name, bytes, most),
        Some(Container::Rar) => {
            let pages = in_reading_order(name, rar_pages(name, bytes, most)?)?;
            Ok(Box::new(pages.into_iter().map(Ok)))
        }
        None => Err(CreateError::Invalid(format!("{name}: this isn't a ZIP or RAR archive, as comics are"))),
    }
}

/// `pages` sorted by their names; a comic without any is refused.
fn in_reading_order<T>(name: &str, mut pages: Vec<(String, T)>) -> Result<Vec<(String, T)>, CreateError> {
    if pages.is_empty() {
        return Err(CreateError::Invalid(format!("{name}: the comic has no page images")));
    }
    pages.sort_by(|(a, _), (b, _)| reading_order(a, b));
    Ok(pages)
}

fn zip_pages<'a>(name: &'a str, bytes: &'a [u8], most: Limits) -> Result<Box<dyn Iterator<Item = Result<Page, CreateError>> + 'a>, CreateError> {
    let bad = move |e: craft_zip::Error| CreateError::Invalid(format!("{name}: {e}"));
    let limits = craft_zip::Limits { max_entries: most.entries, max_total_bytes: most.total_bytes };
    let mut archive = craft_zip::Archive::open(bytes, limits).map_err(bad)?;
    // `craft-zip` keeps one entry per name, so the other page would be lost.
    if archive.has_duplicate_names() {
        return Err(CreateError::Invalid(format!("{name}: the comic holds two files with the same name")));
    }
    let mut found = Vec::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let Some(page) = archive.raw_entry_name(index).map_err(bad)? else { continue };
        if !is_page(&page) || archive.entry_is_dir(index).map_err(bad)? == Some(true) {
            continue;
        }
        if leads_out(&page) {
            return Err(unsafe_name(name, &page));
        }
        if archive.entry_is_symlink(index).map_err(bad)? == Some(true) {
            return Err(only_a_link(name, &page));
        }
        // Refused now rather than after minutes of work; the sizes may lie, so reading counts too.
        let size = archive.entry_sizes(index).map_err(bad)?.map_or(0, |(unpacked, _)| unpacked);
        total = total.saturating_add(size);
        if size > most.page_bytes || total > most.total_bytes {
            return Err(CreateError::Image(format!("{name}: {page}"), TOO_LARGE.into()));
        }
        found.push((page, index));
    }
    Ok(Box::new(in_reading_order(name, found)?.into_iter().map(move |(page, index)| {
        // `read_index` refuses a name from the root, which the other reads.
        let data = match archive.read_index(index, most.page_bytes).map_err(bad)? {
            Some(data) => Some(data),
            None => archive.read_virtual_index(index, most.page_bytes).map_err(bad)?,
        };
        data.map_or_else(|| Err(unsafe_name(name, &page)), |data| Ok((page.clone(), data)))
    })))
}

/// The name of a RAR member. Old RARs store names in a code page they don't name: unless all of an
/// archive's are UTF-8 (`utf8`), each byte stands for itself, so that two names stay two.
fn member_name(raw: &[u8], utf8: bool) -> String {
    if utf8 { String::from_utf8_lossy(raw).into_owned() } else { raw.iter().map(|&b| char::from(b)).collect() }
}

fn rar_pages(name: &str, bytes: &[u8], most: Limits) -> Result<Vec<Page>, CreateError> {
    let bad = |e: rars::Error| CreateError::Invalid(format!("{name}: {e}"));
    let protected = || CreateError::Invalid(format!("{name}: the comic is protected with a password, which PdfCraft can't open yet"));
    let options = rars::ArchiveReadOptions::new()
        .with_max_header_count(most.entries)
        .with_max_member_output_bytes(most.page_bytes)
        .with_max_total_output_bytes(most.total_bytes)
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
    // A file that ends between two members reads without an error, the rest missing.
    if archive.truncation().is_some_and(|cut| !cut.members_complete) {
        return Err(CreateError::Invalid(format!("{name}: the comic is cut short, so pages may be missing")));
    }
    let utf8 = archive.members().all(|m| std::str::from_utf8(m.meta.name_bytes()).is_ok());
    let mut names = std::collections::BTreeMap::new();
    for (index, member) in archive.members().enumerate() {
        let page = member_name(member.meta.name_bytes(), utf8);
        if !is_page(&page) || member.meta.is_directory {
            continue;
        }
        if leads_out(&page) {
            return Err(unsafe_name(name, &page));
        }
        if !member.meta.has_payload() {
            return Err(only_a_link(name, &page));
        }
        if member.meta.is_encrypted {
            return Err(protected());
        }
        names.insert(index, page);
    }
    // One pass in archive order: a solid archive's pages each need the files before them, which
    // `rars` counts like pages.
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
/// a JPEG or JPEG 2000 isn't checked, so damage inside it isn't noticed here.
pub fn from_comic(name: &str, bytes: &[u8], page: ImagePage) -> Result<Document, CreateError> {
    convert(name, bytes, page, LIMITS)
}

/// [`from_comic`], refused when it takes more than `most`.
fn convert(name: &str, bytes: &[u8], page: ImagePage, most: Limits) -> Result<Document, CreateError> {
    let mut doc = image_pages(pages(name, bytes, most)?, ImageResolution::Embedded, page, Some(most)).map_err(|e| match e {
        CreateError::Image(page, why) => CreateError::Image(format!("{name}: {page}"), why),
        e => e,
    })?;
    set_title(&mut doc, name.rsplit_once('.').map_or(name, |(stem, _)| stem));
    Ok(doc)
}

#[cfg(test)]
mod tests;
