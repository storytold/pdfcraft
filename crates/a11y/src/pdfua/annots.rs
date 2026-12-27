//! The annotation conditions of PDF/UA: tagging, descriptions, languages and tab order.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_model::Page;

use super::Collected;
use super::checks::{Owner, dict_at};
use crate::structure::pdf_name;
use crate::{Finding, content};

type Values = Vec<(&'static str, String)>;

/// Whether annotation `a` has a normal appearance: its /AP /N is a stream or a dictionary.
fn has_appearance(doc: &Document, a: &Dict) -> bool {
    let n = a.get(b"AP").map(|ap| doc.resolve(ap)).and_then(|ap| ap.as_dict().and_then(|d| d.get(b"N").map(|n| doc.resolve(n))));
    n.is_some_and(|n| n.as_dict().is_some() || matches!(&*n, Object::Stream(_)))
}

/// Whether annotation `a` has some area inside `crop`. A rectangle of no width or height, or one
/// wholly outside the page, shows nothing; a missing or malformed one is taken to show.
fn shows_on(doc: &Document, a: &Dict, crop: [f64; 4]) -> bool {
    let Some(r) = a.get(b"Rect").map(|r| doc.resolve(r)) else { return true };
    // Exactly four numbers; anything else is no rectangle, so it is not known to be off the page.
    let Some(v) = r.as_array().and_then(|v| v.iter().map(|x| doc.resolve(x).as_f64()).collect::<Option<Vec<f64>>>()) else { return true };
    let [x0, y0, x1, y1] = v.as_slice() else { return true };
    if ![x0, y0, x1, y1].iter().all(|x| x.is_finite()) {
        return true;
    }
    let (left, right, bottom, top) = (x0.min(*x1), x0.max(*x1), y0.min(*y1), y0.max(*y1));
    left < right && bottom < top && left < crop[2] && right > crop[0] && bottom < crop[3] && top > crop[1]
}

/// An embedded file's specification (it has /EF) lacks a non-empty F or UF. A specification
/// without an embedded file is not held to this.
pub(super) fn file_spec_incomplete(doc: &Document, spec: &Dict) -> bool {
    content::present(doc, spec, b"EF") && !(content::text_of(doc, spec, b"F").is_some() && content::text_of(doc, spec, b"UF").is_some())
}

/// One annotation, with what a finding about it needs.
struct Annot<'a> {
    doc: &'a Document,
    dict: &'a Dict,
    obj: Option<ObjRef>,
    page: usize,
    owner: Option<&'a Owner>,
    /// The document sets a language (the catalog's /Lang or the XMP's).
    doc_lang: bool,
}

impl Annot<'_> {
    fn place(&self, pattern: &'static str, mut values: Values) -> Finding {
        values.push(("{p}", (self.page + 1).to_string()));
        let mut f = Finding::worded(Some(self.page), pattern, values);
        f.object = self.obj;
        f.bbox = content::annotation_rect(self.doc, self.dict);
        f
    }

    fn kind(&self) -> (&'static str, String) {
        ("{}", pdf_name(self.dict.name(b"Subtype").unwrap_or(b"")))
    }

    /// The tag around it is `want`, or `id` fails (`untagged` words the missing tag).
    fn tagged_as(&self, c: &mut Collected, id: &'static str, want: &[u8], untagged: (&'static str, Values)) {
        match self.owner {
            None => c.add(id, self.place(untagged.0, untagged.1)),
            Some(o) if o.ty.as_slice() != want => c.add(
                id,
                self.place(
                    "{} annotation on page {p} is in a {ty} tag, not {want}",
                    vec![self.kind(), ("{ty}", pdf_name(&o.ty)), ("{want}", pdf_name(want))],
                ),
            ),
            Some(_) => {}
        }
    }

    fn has_alt(&self) -> bool {
        self.owner.is_some_and(|o| o.alt)
    }

    /// Text that describes it has no language: neither the document's, the tag's nor its own.
    fn lang_missing(&self) -> bool {
        !self.doc_lang && !self.owner.is_some_and(|o| o.lang)
    }

    fn file_attachment(&self, c: &mut Collected) {
        if dict_at(self.doc, self.dict, b"FS").is_some_and(|fs| file_spec_incomplete(self.doc, &fs)) {
            c.add("28-016", self.place("File attachment annotation on page {p}: its file specification lacks F or UF", Vec::new()));
        }
    }

    /// A form field widget. Each widget is judged on its own; a field with several that fail is
    /// reported once.
    fn widget(&self, c: &mut Collected, fields_seen: &mut HashSet<ObjRef>) {
        self.tagged_as(c, "28-010", b"Form", ("Form field on page {p} isn't tagged", Vec::new()));
        // The field is the widget when it has a name, else its parent.
        let field = if self.dict.contains(b"T") { self.obj } else { self.dict.get(b"Parent").and_then(Object::as_ref) };
        let field_dict = field.and_then(|f| self.doc.get(f).as_dict().cloned()).unwrap_or_else(|| self.dict.clone());
        let tooltip = content::text_of(self.doc, &field_dict, b"TU").is_some();
        let name = ("{}", field.map(|f| content::full_name(self.doc, f)).unwrap_or_default());
        // The language of the description is each widget's own (its tag), the description the field's.
        if tooltip && self.lang_missing() {
            c.add("11-005", self.place("Field \"{}\" on page {p}: its description has no language (Lang)", vec![name.clone()]));
        }
        if !tooltip && !self.has_alt() && field.is_none_or(|f| fields_seen.insert(f)) {
            c.add("28-005", self.place("Field \"{}\" on page {p} has no description (TU), and its tag no alternate text", vec![name.clone()]));
        }
    }

    /// The annotation has no tag, and the part of the tree not read may hold it: what its tag has
    /// no part in is checked, the rest is undecided.
    fn undecided(&self, c: &mut Collected) {
        TAG_IDS.iter().for_each(|id| c.unsure(id));
        match self.dict.name(b"Subtype") {
            Some(b"Link") => self.link_description(c),
            Some(b"FileAttachment") => self.file_attachment(c),
            _ => {}
        }
    }

    fn link_description(&self, c: &mut Collected) {
        if content::text_of(self.doc, self.dict, b"Contents").is_none() {
            c.add("28-012", self.place("Link annotation on page {p} has no description (Contents)", Vec::new()));
        }
    }

    fn link(&self, c: &mut Collected) {
        self.tagged_as(c, "28-011", b"Link", ("{} annotation on page {p} isn't tagged", vec![self.kind()]));
        self.link_description(c);
        if content::text_of(self.doc, self.dict, b"Contents").is_some() && self.lang_missing() {
            c.add("11-004", self.place("{} annotation on page {p}: its description has no language (Lang)", vec![self.kind()]));
        }
    }

    fn other(&self, c: &mut Collected) {
        self.tagged_as(c, "28-002", b"Annot", ("{} annotation on page {p} isn't tagged", vec![self.kind()]));
        let described = content::text_of(self.doc, self.dict, b"Contents").is_some();
        if !described && !self.has_alt() {
            c.add("28-004", self.place("{} annotation on page {p} has no description (Contents), and its tag no alternate text", vec![self.kind()]));
        } else if described && self.lang_missing() {
            c.add("11-004", self.place("{} annotation on page {p}: its description has no language (Lang)", vec![self.kind()]));
        }
    }
}

/// The page's tab order must be the structure order.
fn tab_order(doc: &Document, page: &Page, p: usize, c: &mut Collected) {
    let on_page = ("{p}", (p + 1).to_string());
    match page.dict.get(b"Tabs").map(|t| doc.resolve(t)).as_deref().map(|t| t.as_name().map(<[u8]>::to_vec)) {
        None => c.add("28-008", Finding::worded(Some(p), "Page {p} has annotations but no tab order (Tabs)", vec![on_page])),
        Some(Some(t)) if t == b"S" => {}
        Some(t) => c.add(
            "28-009",
            Finding::worded(
                Some(p),
                "Page {p} has annotations and tabs in {} order, not structure order (S)",
                vec![("{}", t.map(|t| pdf_name(&t)).unwrap_or_default()), on_page],
            ),
        ),
    }
}

/// The conditions on an annotation that its tag has a part in.
const TAG_IDS: [&str; 7] = ["11-004", "11-005", "28-002", "28-004", "28-005", "28-010", "28-011"];

/// The annotation conditions, page by page. `owners` are the elements holding annotations, and
/// whether the whole tree was read: if not, an annotation without one is undecided.
pub(super) fn annotations(doc: &Document, pages: &[Page], (owners, complete): (&HashMap<ObjRef, Owner>, bool), doc_lang: bool, c: &mut Collected) {
    let mut fields_seen = HashSet::new();
    for (p, page) in pages.iter().enumerate() {
        let list = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        let annots: Vec<(Option<ObjRef>, Dict)> = list.iter().filter_map(|x| doc.resolve(x).as_dict().cloned().map(|d| (x.as_ref(), d))).collect();
        if annots.is_empty() {
            continue;
        }
        let crop = page.crop(doc);
        // Checkpoint 28 exempts popups and annotations that aren't shown from every one of its
        // conditions, so a page with no others needs no tab order.
        let is_hidden = |dict: &Dict| dict.get(b"F").and_then(|f| doc.resolve(f).as_int()).is_some_and(|f| f & 2 != 0) || !shows_on(doc, dict, crop);
        if annots.iter().any(|(_, d)| d.name(b"Subtype") != Some(b"Popup") && !is_hidden(d)) {
            tab_order(doc, page, p, c);
        }
        for (obj, dict) in &annots {
            let owner = obj.and_then(|r| owners.get(&r));
            let a = Annot { doc, dict, obj: *obj, page: p, owner, doc_lang };
            let hidden = is_hidden(dict);
            // Fonts an appearance stream draws with aren't read, so 31-009 can't be passed.
            if !hidden && has_appearance(doc, dict) {
                c.unsure("31-009");
            }
            let subtype = dict.name(b"Subtype").unwrap_or(b"");
            match subtype {
                b"TrapNet" | b"PrinterMark" if hidden => {}
                b"TrapNet" => c.add("28-007", a.place("Page {p} has a trap network annotation (TrapNet)", Vec::new())),
                b"PrinterMark" => {
                    if owner.is_some() || content::present(doc, dict, b"StructParent") {
                        c.add("28-017", a.place("Printer's mark annotation on page {p} is in the structure tree", Vec::new()));
                    } else if !complete {
                        c.unsure("28-017");
                    }
                }
                // Popups belong to their parent annotation and are not tagged; hidden ones, and
                // ones with no area on the page, are not presented at all.
                b"Popup" => {}
                _ if hidden => {}
                _ if owner.is_none() && !complete => a.undecided(c),
                b"Widget" => a.widget(c, &mut fields_seen),
                b"Link" => a.link(c),
                b"FileAttachment" => {
                    a.file_attachment(c);
                    a.other(c);
                }
                _ => a.other(c),
            }
        }
    }
}
