//! OpenXPS (ECMA-388, "Open XML Paper Specification") documents: XML fixed pages in an OPC
//! package, read and converted to PDF.
//!
//! The package is read with `craft-opc` and each part with `craft-xml`; a FixedPage is walked
//! in document order and written as one PDF content stream per page. Page units are 1/96 inch,
//! so the content starts with a matrix that maps them to points (1/72 inch) and turns the
//! y-down XPS space into the y-up PDF one.
//!
//! The converter is deliberately strict: a construct that would change how a page looks and is
//! not supported is an error naming the page and element, never silently dropped.

mod brush;
mod geom;
mod glyphs;
mod page;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use craft_opc::{Limits, Package};
use craft_xml::{El, Options};
use pdfcraft_cos::Document;

use crate::CreateError;

pub use self::page::Renderer;

/// Extension of an OpenXPS document (ECMA-388 §F.15).
pub const XPS_EXTENSIONS: [&str; 2] = ["xps", "oxps"];

/// Most ZIP entries, bytes of one part and bytes of the whole package read from an OpenXPS file.
/// A page, its images and its fonts are parts; a hostile package is bounded like any other input.
const LIMITS: Limits = Limits::new(16_384, 64 << 20, 512 << 20);

/// The most fixed pages one package may collect, however often a FixedDocument is referenced:
/// re-reading one document per reference must not expand a small package without bound. This is
/// the page count the rest of Create allows a made document (`blank`, `from_contents`).
const MAX_PAGES: usize = 10_000;

/// Whether `bytes` named `name` is an OpenXPS document: an `.xps` or `.oxps` name and a ZIP
/// package. The package itself names its fixed representation; a ZIP that is not one is
/// refused when it is read, not here.
pub fn is_xps(name: &str, bytes: &[u8]) -> bool {
    let lower = name.to_ascii_lowercase();
    XPS_EXTENSIONS.iter().any(|ext| lower.ends_with(&format!(".{ext}"))) && bytes.starts_with(b"PK\x03\x04")
}

/// Read the OpenXPS document `bytes` named `name` and convert it to a PDF document.
pub fn xps_to_pdf(name: &str, bytes: &[u8]) -> Result<Document, CreateError> {
    let package = Package::open(bytes, &LIMITS).map_err(|e| bad(name, &format!("not an OpenXPS package: {e}")))?;
    let pages = fixed_pages(&package).map_err(|e| bad(name, &e))?;
    if pages.is_empty() {
        return Err(bad(name, "the package has no fixed pages"));
    }
    let mut doc = Document::new_empty();
    let mut tree = crate::Pages::of(&doc)?;
    for (index, part) in pages.iter().enumerate() {
        let xml = package
            .xml(part, &Options::local())
            .map_err(|e| bad(name, &format!("{part}: {e}")))?
            .ok_or_else(|| bad(name, &format!("{part}: the page is missing from the package")))?;
        let mut renderer = Renderer::new(&package, part);
        let (width, height) = renderer.render_page(&mut doc, &xml).map_err(|e| bad(name, &format!("page {}: {e}", index + 1)))?;
        let (resources, content) = renderer.finish();
        tree.add(&mut doc, width, height, resources, Some(content));
    }
    tree.finish(&mut doc)?;
    crate::set_title(&mut doc, name.rsplit_once('.').map_or(name, |(s, _)| s));
    Ok(doc)
}

/// Every FixedPage part of the package, in document order: the FixedDocumentSequence's
/// DocumentReferences, each FixedDocument's PageContents.
fn fixed_pages(package: &Package) -> Result<Vec<String>, String> {
    let sequence = fixed_representation(package)?;
    let xml = package
        .xml(&sequence, &Options::local())
        .map_err(|e| format!("{sequence}: {e}"))?
        .ok_or_else(|| format!("{sequence}: the fixed representation is missing from the package"))?;
    if xml.local() != "FixedDocumentSequence" {
        return Err(format!("{sequence}: expected a FixedDocumentSequence, found <{}>", xml.local()));
    }
    let mut pages = Vec::new();
    // Each document's page parts, read once however often the sequence names it: parsing it again for every reference
    // would let a small package with one large document cost work without end, even when it has no pages to count.
    let mut documents: HashMap<String, Vec<String>> = HashMap::new();
    for reference in xml.children("DocumentReference") {
        let source = reference.attr("Source").ok_or_else(|| format!("{sequence}: a DocumentReference has no Source"))?;
        let document = resolve_part(package, &sequence, source);
        let contents = match documents.entry(document) {
            Entry::Occupied(read) => read.into_mut(),
            Entry::Vacant(new) => {
                let contents = document_pages(package, new.key())?;
                new.insert(contents)
            }
        };
        if contents.len() > MAX_PAGES.saturating_sub(pages.len()) {
            return Err(format!("{sequence}: too many fixed pages (over {MAX_PAGES})"));
        }
        pages.extend_from_slice(contents);
    }
    Ok(pages)
}

#[cfg(test)]
thread_local! {
    /// The fixed documents this thread has parsed.
    static DOCUMENTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The page parts of the FixedDocument part `document`, in order.
fn document_pages(package: &Package, document: &str) -> Result<Vec<String>, String> {
    #[cfg(test)]
    DOCUMENTS_READ.with(|n| n.set(n.get() + 1));
    let xml = package
        .xml(document, &Options::local())
        .map_err(|e| format!("{document}: {e}"))?
        .ok_or_else(|| format!("{document}: the document is missing from the package"))?;
    if xml.local() != "FixedDocument" {
        return Err(format!("{document}: expected a FixedDocument, found <{}>", xml.local()));
    }
    xml.children("PageContent")
        .map(|content| {
            let source = content.attr("Source").ok_or_else(|| format!("{document}: a PageContent has no Source"))?;
            Ok(resolve_part(package, document, source))
        })
        .collect()
}

/// The FixedDocumentSequence part: the package's fixed-representation relationship, or the one
/// part whose content type or name says it is a fixed document sequence.
fn fixed_representation(package: &Package) -> Result<String, String> {
    let rels = package.rels("");
    if let Some(rel) = rels.first("fixedrepresentation") {
        return Ok(rel.target.clone());
    }
    let types = package.content_types();
    package
        .names()
        .find(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".fdseq")
                || types.of(name).is_some_and(|t| {
                    let t = t.to_ascii_lowercase();
                    t.ends_with("fixeddocumentsequence+xml")
                })
        })
        .map(str::to_string)
        .ok_or_else(|| "the package has no FixedDocumentSequence".to_string())
}

/// Part name `target` resolved against the directory of the part `from` (§9.1.1). The escaped
/// spelling is tried first (a package may store `Pages/1%20cover.fpage` as written), then the
/// percent-decoded one, as `craft-opc`'s relationship reader does.
fn resolve_part(package: &Package, from: &str, target: &str) -> String {
    let dir = craft_opc::dir_of(from);
    let escaped = craft_opc::resolve(dir, target);
    if package.canonical(&escaped).is_some() {
        return escaped;
    }
    craft_opc::resolve(dir, &craft_opc::percent_decode(target))
}

/// An OpenXPS error for `name`, prefixed with the file name.
fn bad(name: &str, message: &str) -> CreateError {
    CreateError::Xps(format!("{name}: {message}"))
}

/// A 2D affine transform in the XPS/Microsoft convention `(M11, M12, M21, M22, OffsetX,
/// OffsetY)`: `x' = x·M11 + y·M21 + OffsetX`, `y' = x·M12 + y·M22 + OffsetY`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    /// Parse `"m11,m12,m21,m22,offsetX,offsetY"` (commas or whitespace between the numbers).
    pub fn parse(s: &str) -> Result<Matrix, String> {
        let values = geom::numbers(s);
        if values.len() != 6 {
            return Err(format!("a matrix needs 6 numbers, found {} in {s:?}", values.len()));
        }
        let mut v = values.into_iter();
        match (v.next(), v.next(), v.next(), v.next(), v.next(), v.next()) {
            (Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)) => Ok(Matrix { a, b, c, d, e, f }),
            _ => Err(format!("a matrix needs 6 numbers in {s:?}")),
        }
    }

    /// `self` first, then `next` (the product `self · next`).
    pub fn then(self, next: Matrix) -> Matrix {
        Matrix {
            a: self.a * next.a + self.b * next.c,
            b: self.a * next.b + self.b * next.d,
            c: self.c * next.a + self.d * next.c,
            d: self.c * next.b + self.d * next.d,
            e: self.e * next.a + self.f * next.c + next.e,
            f: self.e * next.b + self.f * next.d + next.f,
        }
    }

    pub fn is_identity(self) -> bool {
        self == Matrix::IDENTITY
    }

    /// The PDF `cm` operands, in PDF's (identical) row-vector order.
    pub fn pdf(self) -> String {
        format!(
            "{} {} {} {} {} {} cm",
            geom::num(self.a),
            geom::num(self.b),
            geom::num(self.c),
            geom::num(self.d),
            geom::num(self.e),
            geom::num(self.f)
        )
    }
}

/// A brush resource in a FixedPage, parsed from its markup.
pub(crate) use self::brush::Brush;

/// A resource dictionary in scope: `x:Key` to the element it names.
pub(crate) type Resources = std::collections::BTreeMap<String, El>;

/// The XML children of `el` that are not property elements (`Path.Data`, `Canvas.Resources`…):
/// the drawing content, in document order.
pub(crate) fn content_children(el: &El) -> impl Iterator<Item = &El> {
    el.elements().filter(|child| !child.local().contains('.'))
}

/// The property element `name` of `el` (`<Path.Data>`, `<Glyphs.Fill>`…), which keeps the
/// owner's name as a dot-separated prefix.
pub(crate) fn property<'a>(el: &'a El, name: &str) -> Option<&'a El> {
    el.elements().find(|child| child.local() == name || child.local().ends_with(&format!(".{name}")))
}
