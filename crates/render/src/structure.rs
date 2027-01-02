//! Read-only structure inspection backed by the lazy COS reader. Keep the existing
//! inspector's lopdf object vocabulary while loading only the objects its queries use.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use lopdf::{Dictionary, Error, Object, ObjectId, Result};
use pdfcraft_cos::{Document, Object as CosObject};

pub(crate) trait Structure {
    fn trailer(&self) -> &Dictionary;
    fn get_object(&self, id: ObjectId) -> Result<&Object>;
    fn encrypted(&self) -> bool;

    fn dereference<'a>(&'a self, mut object: &'a Object) -> Result<(Option<ObjectId>, &'a Object)> {
        let mut id = None;
        for _ in 0..128 {
            match object {
                Object::Reference(reference) => {
                    id = Some(*reference);
                    object = self.get_object(*reference)?;
                }
                _ => return Ok((id, object)),
            }
        }
        Err(Error::ReferenceLimit)
    }

    fn get_dictionary(&self, id: ObjectId) -> Result<&Dictionary> {
        self.get_object(id).and_then(|o| self.dereference(o)).and_then(|(_, o)| o.as_dict())
    }

    /// The dictionary of the form XObject `id`; `None` for an image or anything else.
    fn form_dict(&self, id: ObjectId) -> Option<Cow<'_, Dictionary>> {
        let dict = &self.get_object(id).ok()?.as_stream().ok()?.dict;
        let subtype = dict.get(b"Subtype").and_then(|o| self.dereference(o)).and_then(|(_, o)| o.as_name());
        subtype.is_ok_and(|n| n == b"Form").then_some(Cow::Borrowed(dict))
    }

    /// The dictionary of the stream object `id`, whatever the stream is; `None` for anything else. A
    /// reader that keeps what it reads may answer without keeping the stream's data.
    fn stream_dict(&self, id: ObjectId) -> Option<Cow<'_, Dictionary>> {
        Some(Cow::Borrowed(&self.get_object(id).ok()?.as_stream().ok()?.dict))
    }

    fn catalog(&self) -> Result<&Dictionary> {
        self.trailer().get(b"Root").and_then(Object::as_reference).and_then(|id| self.get_dictionary(id))
    }

    fn page_ids(&self) -> Vec<ObjectId> {
        let mut pages = Vec::new();
        let Ok(root) = self.catalog().and_then(|c| c.get(b"Pages")).and_then(Object::as_reference) else { return pages };
        let mut pending = vec![(root, 0usize)];
        let mut seen = HashSet::new();
        while let Some((id, depth)) = pending.pop() {
            if depth > 256 || !seen.insert(id) {
                continue;
            }
            let Ok(dict) = self.get_dictionary(id) else { continue };
            match dict.get_type() {
                Ok(b"Page") => {
                    // Keep the effective u32 page-count bound without trusting /Count.
                    if u32::try_from(pages.len()).ok().and_then(|n| n.checked_add(1)).is_none() {
                        return pages;
                    }
                    pages.push(id);
                }
                Ok(b"Pages") => {
                    if let Ok(kids) = dict.get(b"Kids").and_then(|o| self.dereference(o)).and_then(|(_, o)| o.as_array()) {
                        pending.extend(kids.iter().rev().filter_map(|k| k.as_reference().ok()).map(|id| (id, depth + 1)));
                    }
                }
                _ => {}
            }
        }
        pages
    }

    // The nearest /Resources of the page and its ancestors, as a page inherits it (PDF 32000-1,
    // 7.7.3.4): the page's own, else its parent's, and so on. One written directly in a /Pages node
    // is inherited as one held by reference is (#11358), and a page with resources of its own,
    // even without /Font, inherits none. Stop cycles and excessive inheritance depth.
    fn get_page_fonts(&self, page: ObjectId) -> Result<BTreeMap<Vec<u8>, &Dictionary>> {
        let mut resources = None;
        let mut current = Some(page);
        let mut seen = HashSet::new();
        while let Some(id) = current {
            if !seen.insert(id) {
                return Err(Error::ReferenceCycle(id));
            }
            // The page plus up to 100 ancestors, as lopdf's own walk allowed.
            if seen.len() > 101 {
                return Err(Error::RecursionLimit);
            }
            let dict = self.get_dictionary(id)?;
            resources = match dict.get(b"Resources") {
                Ok(Object::Dictionary(dict)) => Some(dict),
                Ok(Object::Reference(id)) => self.get_dictionary(*id).ok(),
                _ => None,
            };
            if resources.is_some() {
                break;
            }
            current = dict.get(b"Parent").and_then(Object::as_reference).ok();
        }
        let mut fonts = BTreeMap::new();
        if let Some(resources) = resources
            && let Ok(dict) = resources.get(b"Font").and_then(|o| self.dereference(o)).and_then(|(_, o)| o.as_dict())
        {
            for (name, font) in dict.iter() {
                if let Ok(font) = self.dereference(font).and_then(|(_, o)| o.as_dict()) {
                    fonts.insert(name.clone(), font);
                }
            }
        }
        Ok(fonts)
    }
}

impl Structure for lopdf::Document {
    fn trailer(&self) -> &Dictionary {
        &self.trailer
    }
    fn get_object(&self, id: ObjectId) -> Result<&Object> {
        self.get_object(id)
    }
    // lopdf's `get_object` already follows an indirect object that holds a reference, so the
    // trait's walk would report the first object of a chain. lopdf's own walk reports the last.
    fn dereference<'a>(&'a self, object: &'a Object) -> Result<(Option<ObjectId>, &'a Object)> {
        lopdf::Document::dereference(self, object)
    }
    fn encrypted(&self) -> bool {
        self.is_encrypted() || self.was_encrypted() || self.trailer.has(b"Encrypt")
    }
    // `page_ids` is not overridden: lopdf's own page-tree walk trusts /Count and pre-allocates
    // by it, so a hostile /Count (a fuzz finding: 4294967295) aborted the process with a 48 GiB
    // allocation. The trait's bounded default walk counts the real pages instead.
    // `get_page_fonts` is not overridden either: lopdf's own walk takes a direct /Resources only
    // from the page itself, so a font inherited from a /Pages node would be missing (#11358).
}

type Slot = (u32, OnceLock<Option<Box<Object>>>);

pub(crate) struct LazyStructure {
    source: Document,
    trailer: Dictionary,
    // Sorted slots keep returned references stable, without allocating by the largest
    // input object number (which can be sparse or hostile). Only queried objects fill slots.
    objects: Vec<Slot>,
    failed: AtomicBool,
}

impl LazyStructure {
    pub(crate) fn new(bytes: Arc<Vec<u8>>, password: Option<&str>) -> std::result::Result<Self, String> {
        let source = Document::open_with_stream_limit(bytes, password, 256 << 20).map_err(|e| e.to_string())?;
        // A file rebuilt because its last update has no `/Prev` is read here as rebuilt: the
        // renderer rebuilds it too, and the fallback reader would follow the cut-off chain.
        if source.structure_repaired() && !source.rebuilt_unlinked_update() {
            return Err("the structure requires compatibility repair".into());
        }
        Self::from_source(source)
    }

    /// Compare a repaired source with the fallback without changing the production repair policy.
    #[cfg(test)]
    pub(crate) fn repaired_for_test(bytes: Arc<Vec<u8>>) -> Self {
        let source = Document::open_with_stream_limit(bytes, None, 256 << 20).unwrap();
        assert!(source.structure_repaired() && !source.rebuilt_unlinked_update());
        Self::from_source(source).unwrap()
    }

    fn from_source(source: Document) -> std::result::Result<Self, String> {
        let trailer = convert_dict(source.trailer(), 0).map_err(|e| e.to_string())?;
        let objects = source.object_numbers().into_iter().map(|n| (n, OnceLock::new())).collect();
        Ok(Self { source, trailer, objects, failed: AtomicBool::new(false) })
    }

    /// Whether object `id` was converted and kept.
    #[cfg(test)]
    pub(crate) fn holds(&self, id: ObjectId) -> bool {
        self.objects.iter().any(|(n, slot)| *n == id.0 && slot.get().is_some())
    }

    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Structure for LazyStructure {
    fn trailer(&self) -> &Dictionary {
        &self.trailer
    }
    fn encrypted(&self) -> bool {
        self.source.security().is_some() || self.trailer.has(b"Encrypt")
    }
    /// The object `id`, read from the lazy source and converted once, then kept; a failed
    /// conversion marks the structure so the caller can fall back to the eager loader.
    fn get_object(&self, id: ObjectId) -> Result<&Object> {
        let missing = || Error::ObjectNotFound(id);
        let slot = self.objects.binary_search_by_key(&id.0, |(n, _)| *n).ok().and_then(|i| self.objects.get(i)).ok_or_else(missing)?;
        if self.source.generation(id.0) != id.1 {
            return Err(missing());
        }
        slot.1
            .get_or_init(|| {
                let result = self.source.try_get(id.0).ok().and_then(|o| convert(&o, 0).ok()).map(Box::new);
                if result.is_none() {
                    self.failed.store(true, Ordering::Relaxed);
                }
                result
            })
            .as_deref()
            .ok_or_else(missing)
    }
    /// Reads the source without filling a slot: `get_object` would copy the data of every image
    /// asked about and keep it as long as this reader. The source still reads the whole object, and
    /// decrypts it in an encrypted file, so only the font list read on demand asks.
    fn form_dict(&self, id: ObjectId) -> Option<Cow<'_, Dictionary>> {
        if self.source.generation(id.0) != id.1 {
            return None;
        }
        let object = self.source.try_get(id.0).ok()?;
        let CosObject::Stream(stream) = &*object else { return None };
        let subtype = stream.dict.get(b"Subtype").map(|o| self.source.resolve(o));
        if subtype.as_ref().and_then(|o| o.as_name()) != Some(b"Form") {
            return None;
        }
        convert_dict(&stream.dict, 0).ok().map(Cow::Owned)
    }
    /// Like `form_dict`, for any stream: a 3D model's data is not copied and kept as long as this
    /// reader (the source still reads the whole object, and decrypts it in an encrypted file).
    fn stream_dict(&self, id: ObjectId) -> Option<Cow<'_, Dictionary>> {
        if self.source.generation(id.0) != id.1 {
            return None;
        }
        let object = self.source.try_get(id.0).ok()?;
        let CosObject::Stream(stream) = &*object else { return None };
        convert_dict(&stream.dict, 0).ok().map(Cow::Owned)
    }
}

/// Nesting `convert` accepts: the same as `pdfcraft_cos`'s parser (each array or dictionary
/// one level), so every object cos parsed converts. A lower limit would turn deep but valid
/// nesting into a lazy-reader failure and force the eager lopdf fallback.
const CONVERT_DEPTH: usize = 128;

/// Convert a cos dictionary to lopdf's, without `/PieceInfo`. `depth` is the nesting level of
/// the dictionary itself; its values sit one level deeper.
fn convert_dict(dict: &pdfcraft_cos::Dict, depth: usize) -> Result<Dictionary> {
    if depth > CONVERT_DEPTH {
        return Err(Error::RecursionLimit);
    }
    dict.iter()
        .filter(|(key, _)| key.as_slice() != PRIVATE_DATA)
        .map(|(key, value)| Ok((key.clone(), convert(value, depth + 1)?)))
        .collect::<Result<Vec<_>>>()
        .map(|items| items.into_iter().collect())
}

/// `/PieceInfo`: an application's private data about a page, form or document (ISO 32000-1
/// §14.5), left out of what inspection keeps. Nothing here reads it, and every object read is
/// kept converted for the inspection's lifetime: InDesign writes kilobytes of it into every page,
/// and a 1,412-page book held over a gigabyte of it (#5873). The file and the editing document are
/// untouched; this is the read-only view inspection walks.
const PRIVATE_DATA: &[u8] = b"PieceInfo";

/// Convert a cos object to lopdf's, failing past [`CONVERT_DEPTH`] levels of arrays and
/// dictionaries.
fn convert(object: &CosObject, depth: usize) -> Result<Object> {
    if depth > CONVERT_DEPTH {
        return Err(Error::RecursionLimit);
    }
    Ok(match object {
        CosObject::Null => Object::Null,
        CosObject::Bool(value) => Object::Boolean(*value),
        CosObject::Int(value) => Object::Integer(*value),
        CosObject::Real(value) => Object::Real(*value as f32),
        CosObject::Name(value) => Object::Name(value.clone()),
        CosObject::String(value) => {
            Object::String(value.bytes.clone(), if value.hex { lopdf::StringFormat::Hexadecimal } else { lopdf::StringFormat::Literal })
        }
        CosObject::Ref(value) => Object::Reference((value.num, value.generation)),
        CosObject::Array(value) => Object::Array(value.iter().map(|o| convert(o, depth + 1)).collect::<Result<_>>()?),
        CosObject::Dict(value) => Object::Dictionary(convert_dict(value, depth)?),
        CosObject::Stream(value) => Object::Stream(lopdf::Stream::new(convert_dict(&value.dict, depth)?, value.raw.to_vec())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hostile page-tree /Count must not abort the process: lopdf's own `get_pages`
    /// pre-allocates by it (fuzz finding: /Count 4294967295 -> a 48 GiB allocation),
    /// the bounded default walk counts the real pages instead.
    #[test]
    fn a_hostile_page_count_does_not_abort_inspection() {
        let pdf = b"%PDF-1.7
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 4294967295 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>
endobj
trailer
<< /Size 4 /Root 1 0 R >>
%%EOF";
        let doc = lopdf::Document::load_mem(&pdf[..]).unwrap();
        let pages = Structure::page_ids(&doc);
        assert_eq!(pages, [(3, 0)], "the walk counts the one real page, not /Count");
    }

    /// #11358: a /Resources dictionary written directly in the /Pages node is inherited by a page
    /// without its own, and both readers list its font.
    #[test]
    fn a_page_lists_the_fonts_of_a_direct_resources_dictionary_in_its_pages_node() {
        let pdf = b"%PDF-1.7
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 5 0 R >> >> >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>
endobj
5 0 obj
<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>
endobj
trailer
<< /Size 6 /Root 1 0 R >>
%%EOF";
        let names = |fonts: BTreeMap<Vec<u8>, &Dictionary>| -> Vec<(Vec<u8>, Vec<u8>)> {
            fonts.into_iter().map(|(name, font)| (name, font.get(b"BaseFont").unwrap().as_name().unwrap().to_vec())).collect()
        };
        let expected = vec![(b"F1".to_vec(), b"Helvetica".to_vec())];
        let mut doc = lopdf::Document::load_mem(&pdf[..]).unwrap();
        assert_eq!(names(Structure::get_page_fonts(&doc, (3, 0)).unwrap()), expected, "the compatibility reader");
        // Written again with a cross-reference table, which the lazy reader needs.
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let lazy = LazyStructure::new(Arc::new(bytes), None).unwrap();
        assert_eq!(names(Structure::get_page_fonts(&lazy, (3, 0)).unwrap()), expected, "the lazy reader");
    }

    /// A page with exactly 100 /Pages ancestors still lists the fonts of its own /Resources; one
    /// more ancestor reaches the inheritance limit.
    #[test]
    fn page_fonts_accept_exactly_one_hundred_ancestors() {
        let chain = |ancestors: u32| {
            let mut doc = lopdf::Document::with_version("1.7");
            let mut font = Dictionary::new();
            font.set("Type", Object::Name(b"Font".to_vec()));
            font.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
            doc.objects.insert((1, 0), Object::Dictionary(font));
            // Objects 2..=ancestors+1 are the /Pages nodes, the page follows them. The fonts are in
            // the topmost node, so the walk climbs every ancestor to reach them.
            let mut fonts = Dictionary::new();
            fonts.set("F1", Object::Reference((1, 0)));
            let mut resources = Dictionary::new();
            resources.set("Font", Object::Dictionary(fonts));
            for n in 2..ancestors + 2 {
                let mut node = Dictionary::new();
                node.set("Type", Object::Name(b"Pages".to_vec()));
                if n > 2 {
                    node.set("Parent", Object::Reference((n - 1, 0)));
                } else {
                    node.set("Resources", Object::Dictionary(resources.clone()));
                }
                doc.objects.insert((n, 0), Object::Dictionary(node));
            }
            let mut page = Dictionary::new();
            page.set("Type", Object::Name(b"Page".to_vec()));
            page.set("Parent", Object::Reference((ancestors + 1, 0)));
            doc.objects.insert((ancestors + 2, 0), Object::Dictionary(page));
            (doc, (ancestors + 2, 0))
        };
        let (doc, page) = chain(100);
        assert_eq!(Structure::get_page_fonts(&doc, page).unwrap().len(), 1);
        let (doc, page) = chain(101);
        assert!(matches!(Structure::get_page_fonts(&doc, page), Err(Error::RecursionLimit)));
    }

    /// A page with a /Resources of its own, even an empty one, inherits none from its /Pages node.
    #[test]
    fn a_page_with_its_own_resources_inherits_no_fonts_from_its_pages_node() {
        let pdf = b"%PDF-1.7
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /Resources << /Font << /F1 5 0 R >> >> >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>
endobj
4 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources 6 0 R >>
endobj
5 0 obj
<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>
endobj
6 0 obj
<< /Font << /F2 7 0 R >> >>
endobj
7 0 obj
<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>
endobj
trailer
<< /Size 8 /Root 1 0 R >>
%%EOF";
        let names = |fonts: BTreeMap<Vec<u8>, &Dictionary>| fonts.into_keys().collect::<Vec<_>>();
        let mut doc = lopdf::Document::load_mem(&pdf[..]).unwrap();
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let lazy = LazyStructure::new(Arc::new(bytes), None).unwrap();
        for (reader, structure) in [("compatibility", &doc as &dyn Structure), ("lazy", &lazy)] {
            assert!(names(structure.get_page_fonts((3, 0)).unwrap()).is_empty(), "{reader}: the empty /Resources is the page's");
            assert_eq!(names(structure.get_page_fonts((4, 0)).unwrap()), [b"F2".to_vec()], "{reader}: only the page's own font");
        }
    }

    fn nested_sparse_page_tree(repeated_and_cyclic: bool) -> lopdf::Document {
        let mut doc = lopdf::Document::with_version("1.7");
        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", Object::Reference((5, 0)));
        doc.objects.insert((17, 0), Object::Dictionary(catalog));

        let mut pages = Dictionary::new();
        pages.set("Type", Object::Name(b"Pages".to_vec()));
        pages.set("Kids", vec![Object::Reference((31, 0)), Object::Reference((88, 0))]);
        pages.set("Count", Object::Integer(if repeated_and_cyclic { 5 } else { 3 }));
        doc.objects.insert((5, 0), Object::Dictionary(pages));

        let mut nested = Dictionary::new();
        nested.set("Type", Object::Name(b"Pages".to_vec()));
        nested.set("Parent", Object::Reference((5, 0)));
        let kids = if repeated_and_cyclic {
            vec![Object::Reference((12, 0)), Object::Reference((5, 0)), Object::Reference((31, 0)), Object::Reference((42, 0))]
        } else {
            vec![Object::Reference((12, 0)), Object::Reference((42, 0))]
        };
        nested.set("Kids", kids);
        nested.set("Count", Object::Integer(if repeated_and_cyclic { 4 } else { 2 }));
        doc.objects.insert((88, 0), Object::Dictionary(nested));

        for (id, parent) in [(31, 5), (12, 88), (42, 88)] {
            let mut page = Dictionary::new();
            page.set("Type", Object::Name(b"Page".to_vec()));
            page.set("Parent", Object::Reference((parent, 0)));
            doc.objects.insert((id, 0), Object::Dictionary(page));
        }
        doc.max_id = 88;
        doc.trailer.set("Root", Object::Reference((17, 0)));
        doc
    }

    #[test]
    fn page_walk_keeps_nested_sparse_order_and_first_visit_semantics() {
        let doc = nested_sparse_page_tree(true);
        assert_eq!(Structure::page_ids(&doc), [(31, 0), (12, 0), (42, 0)]);
    }

    #[test]
    fn lazy_and_compatibility_walks_keep_nested_sparse_order() {
        let mut source = nested_sparse_page_tree(false);
        let mut bytes = Vec::new();
        source.save_to(&mut bytes).unwrap();
        let expected = [(31, 0), (12, 0), (42, 0)];
        let eager = lopdf::Document::load_mem(&bytes).unwrap();
        let lazy = LazyStructure::new(Arc::new(bytes), None).unwrap();
        assert_eq!(Structure::page_ids(&eager), expected);
        assert_eq!(Structure::page_ids(&lazy), expected);
    }

    #[test]
    fn inspection_loads_only_requested_objects_in_a_compressed_document() {
        let mut source = lopdf::Document::with_version("1.7");
        let catalog = source.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => (2, 0) });
        source.add_object(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference((3, 0))], "Count" => 1 });
        source
            .add_object(lopdf::dictionary! { "Type" => "Page", "Parent" => (2, 0), "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()] });
        source.trailer.set("Root", catalog);
        let unused: Vec<_> = (0..300).map(|i| Object::Reference(source.add_object(lopdf::dictionary! { "Unused" => i }))).collect();
        // Keep these objects reachable when the full writer removes orphan objects,
        // through a catalog extension that the panel inspector has no reason to read.
        source.get_dictionary_mut(catalog).unwrap().set("Uninspected", unused);
        let mut bytes = Vec::new();
        source.save_to(&mut bytes).unwrap();
        let cos = Document::open(Arc::new(bytes)).unwrap();
        let compressed = pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions::default()).unwrap();
        let eager = lopdf::Document::load_mem(&compressed).unwrap();
        let expected = Structure::page_ids(&eager);
        let view = LazyStructure::new(Arc::new(compressed), None).unwrap();
        assert_eq!(view.page_ids().len(), 1);
        assert_eq!(view.page_ids(), expected);
        assert!(!view.failed());
        assert!(
            view.objects.iter().filter(|(_, slot)| slot.get().is_some()).count() <= 3,
            "unused objects must not be materialized to inspect a page tree"
        );
        let unused = view.catalog().unwrap().get(b"Uninspected").unwrap().as_array().unwrap();
        let last = unused.last().unwrap().as_reference().unwrap();
        assert!(matches!(view.get_dictionary(last).unwrap().get(b"Unused"), Ok(Object::Integer(299))));
    }
}
