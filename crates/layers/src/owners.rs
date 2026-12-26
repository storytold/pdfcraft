//! Who else holds an object: the references to each object counted over the whole document, so an
//! array edited in place is known to be no other entry's too (a page's optional content
//! membership dictionary may name the same array).

use std::collections::HashMap;
use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object};

/// Most objects read to count references; a larger document counts as having no proven owner.
const MAX_OBJECTS: usize = 200_000;
/// Most values looked at over all objects.
const MAX_NODES: usize = 8_000_000;
/// Most references followed from one entry to its value.
const MAX_HOPS: usize = 32;

#[derive(Clone)]
pub(crate) struct RefCounts {
    /// Counted over the document once.
    counts: Arc<HashMap<u32, u32>>,
    /// Holders added since by edits that copied a shared array's references into a parent.
    extra: HashMap<u32, u32>,
    /// Whether every object was read; when not, nothing is proven to have one owner.
    complete: bool,
    max_nodes: usize,
}

impl RefCounts {
    pub(crate) fn of(doc: &Document) -> Self {
        Self::with_limits(doc, MAX_OBJECTS, MAX_NODES)
    }

    /// The counts, held to at most `max_objects` objects and `max_nodes` values, which bound the
    /// time and the map (one entry per distinct reference, so at most `max_nodes`).
    fn with_limits(doc: &Document, max_objects: usize, max_nodes: usize) -> Self {
        #[cfg(test)]
        SCANS.with(|n| n.set(n.get() + 1));
        let numbers = doc.object_numbers();
        let mut me = Self { counts: Arc::new(HashMap::new()), extra: HashMap::new(), complete: numbers.len() <= max_objects, max_nodes };
        if !me.complete {
            return me;
        }
        let mut counts = HashMap::new();
        let mut nodes = 0usize;
        me.tally(&Object::Dict(doc.trailer().clone()), &mut counts, &mut nodes);
        for (_, object) in doc.scan_objects_checked() {
            match object {
                Ok(object) => me.tally(&object, &mut counts, &mut nodes),
                Err(_) => me.complete = false,
            }
            if !me.complete {
                break;
            }
        }
        me.counts = Arc::new(counts);
        me
    }

    fn tally(&mut self, root: &Object, counts: &mut HashMap<u32, u32>, nodes: &mut usize) {
        let mut stack = vec![root];
        while let Some(object) = stack.pop() {
            *nodes = nodes.saturating_add(1);
            if *nodes > self.max_nodes {
                self.complete = false;
                return;
            }
            match object {
                Object::Ref(r) => {
                    let n = counts.entry(r.num).or_insert(0);
                    *n = n.saturating_add(1);
                }
                Object::Array(items) => stack.extend(items.iter()),
                Object::Dict(d) => stack.extend(d.iter().map(|(_, v)| v)),
                Object::Stream(s) => stack.extend(s.dict.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
    }

    /// Notes one more holder for each of `refs`: an edit copied them into a parent entry while
    /// the array they came from still holds them.
    pub(crate) fn add_holders(&mut self, refs: impl IntoIterator<Item = ObjRef>) {
        for r in refs {
            let n = self.extra.entry(r.num).or_insert(0);
            *n = n.saturating_add(1);
        }
    }

    fn held(&self, at: &ObjRef) -> u32 {
        let base = self.counts.get(&at.num).copied().unwrap_or(0);
        base.saturating_add(self.extra.get(&at.num).copied().unwrap_or(0))
    }

    /// Whether every read was made, so a count of one is a proof.
    pub(crate) fn complete(&self) -> bool {
        self.complete
    }

    /// Whether the entry holding `head` is the only holder of the objects on the chain from it to
    /// its value. False when that can't be shown.
    pub(crate) fn lone(&self, doc: &Document, head: ObjRef) -> bool {
        if !self.complete {
            return false;
        }
        let mut at = head;
        for _ in 0..MAX_HOPS {
            if self.held(&at) > 1 {
                return false;
            }
            match &*doc.get(at) {
                Object::Ref(next) => at = *next,
                _ => return true,
            }
        }
        false
    }
}

/// Every reference held by `root` or by the values nested directly in it.
pub(crate) fn refs_in(root: &Object) -> Vec<ObjRef> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(object) = stack.pop() {
        match object {
            Object::Ref(r) => found.push(*r),
            Object::Array(items) => stack.extend(items.iter()),
            Object::Dict(d) => stack.extend(d.iter().map(|(_, v)| v)),
            Object::Stream(s) => stack.extend(s.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
    found
}

#[cfg(test)]
thread_local! {
    /// Documents scanned on this thread, for tests of how often a run scans.
    pub(crate) static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_cos::Dict;

    fn doc_with_shared_array() -> (Document, ObjRef, ObjRef) {
        let mut doc = Document::new_empty();
        let array = doc.add(Object::Array(vec![]));
        let once = doc.add(Object::Array(vec![]));
        let mut d = Dict::new();
        d.set("A", Object::Ref(array));
        d.set("B", Object::Ref(array));
        d.set("C", Object::Ref(once));
        doc.add(Object::Dict(d));
        (doc, array, once)
    }

    #[test]
    fn an_array_named_twice_is_not_lone_and_one_named_once_is() {
        let (doc, array, once) = doc_with_shared_array();
        let counts = RefCounts::of(&doc);
        assert!(counts.complete());
        assert!(!counts.lone(&doc, array));
        assert!(counts.lone(&doc, once));
    }

    #[test]
    fn past_the_object_limit_nothing_is_proven_lone() {
        let (doc, _, once) = doc_with_shared_array();
        let counts = RefCounts::with_limits(&doc, 1, MAX_NODES);
        assert!(!counts.complete());
        assert!(!counts.lone(&doc, once));
    }

    #[test]
    fn past_the_value_limit_nothing_is_proven_lone() {
        let (doc, _, once) = doc_with_shared_array();
        let counts = RefCounts::with_limits(&doc, MAX_OBJECTS, 2);
        assert!(!counts.complete());
        assert!(!counts.lone(&doc, once));
    }

    #[test]
    fn references_that_differ_only_in_generation_count_as_one_object() {
        let mut doc = Document::new_empty();
        let array = doc.add(Object::Array(vec![]));
        let mut d = Dict::new();
        d.set("A", Object::Ref(array));
        d.set("B", Object::Ref(ObjRef::new(array.num, array.generation.wrapping_add(1))));
        doc.add(Object::Dict(d));
        assert!(!RefCounts::of(&doc).lone(&doc, array));
    }

    #[test]
    fn a_batch_of_layers_reads_the_references_once() {
        let mut doc = Document::new_empty();
        let layers: Vec<ObjRef> = (0..5)
            .map(|i| {
                let mut g = Dict::new();
                g.set("Type", Object::name("OCG"));
                g.set("Name", Object::String(pdfcraft_cos::PdfString::text(&format!("L{i}"))));
                doc.add(Object::Dict(g))
            })
            .collect();
        let mut ocp = Dict::new();
        ocp.set("OCGs", Object::Array(layers.iter().map(|r| Object::Ref(*r)).collect()));
        ocp.set("D", Object::Dict(Dict::new()));
        let mut catalog = Dict::new();
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("OCProperties", Object::Dict(ocp));
        let root = doc.add(Object::Dict(catalog));
        doc.trailer_mut().set("Root", Object::Ref(root));
        let edit = crate::LayerEdit { visible: Some(false), print: Some(crate::OutputState::Never), ..crate::LayerEdit::default() };
        SCANS.with(|n| n.set(0));
        crate::set_properties_all(&mut doc, &layers, &edit).unwrap();
        assert_eq!(SCANS.with(std::cell::Cell::get), 1, "one scan for five layers, trial and real writes included");
        assert!(layers.iter().all(|l| !crate::properties(&doc, *l).unwrap().visible));
    }

    #[test]
    fn an_arrangement_edit_reads_the_references_once() {
        let mut doc = Document::new_empty();
        let layers: Vec<ObjRef> = (0..3)
            .map(|i| {
                let mut g = Dict::new();
                g.set("Type", Object::name("OCG"));
                g.set("Name", Object::String(pdfcraft_cos::PdfString::text(&format!("L{i}"))));
                doc.add(Object::Dict(g))
            })
            .collect();
        let mut ocp = Dict::new();
        ocp.set("OCGs", Object::Array(layers.iter().map(|r| Object::Ref(*r)).collect()));
        ocp.set("D", Object::Dict(Dict::new()));
        let mut catalog = Dict::new();
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("OCProperties", Object::Dict(ocp));
        let root = doc.add(Object::Dict(catalog));
        doc.trailer_mut().set("Root", Object::Ref(root));
        SCANS.with(|n| n.set(0));
        crate::add_folder(&mut doc, "F", crate::Dest::End).unwrap();
        assert_eq!(SCANS.with(std::cell::Cell::get), 1, "one scan for a folder added to a file with no arrangement");
        SCANS.with(|n| n.set(0));
        crate::move_entry(&mut doc, 0, crate::Dest::End).unwrap();
        assert_eq!(SCANS.with(std::cell::Cell::get), 1, "one scan for a move");
        // The way the engine moves: ask whether it is a no-op, then move.
        SCANS.with(|n| n.set(0));
        assert!(!crate::move_is_noop(&doc, 0, crate::Dest::End));
        crate::move_entry(&mut doc, 0, crate::Dest::End).unwrap();
        assert_eq!(SCANS.with(std::cell::Cell::get), 1, "one scan for the no-op question and the move together");
    }
}
