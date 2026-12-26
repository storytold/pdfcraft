//! Who else holds an object: the references to each object counted over the whole document, so an
//! array edited in place is known to be no other entry's too (a page's optional content
//! membership dictionary may name the same array).

use std::collections::HashMap;

use pdfcraft_cos::{Document, ObjRef, Object};

/// Most objects read to count references; a larger document counts as having no proven owner.
const MAX_OBJECTS: usize = 200_000;
/// Most values looked at over all objects.
const MAX_NODES: usize = 8_000_000;
/// Most references followed from one entry to its value.
const MAX_HOPS: usize = 32;

pub(crate) struct RefCounts {
    counts: HashMap<ObjRef, u32>,
    /// Whether every object was read; when not, nothing is proven to have one owner.
    complete: bool,
}

impl RefCounts {
    pub(crate) fn of(doc: &Document) -> Self {
        let numbers = doc.object_numbers();
        let mut me = Self { counts: HashMap::new(), complete: numbers.len() <= MAX_OBJECTS };
        if !me.complete {
            return me;
        }
        let mut nodes = 0usize;
        me.tally(&Object::Dict(doc.trailer().clone()), &mut nodes);
        for (_, object) in doc.scan_objects_checked() {
            match object {
                Ok(object) => me.tally(&object, &mut nodes),
                Err(_) => me.complete = false,
            }
            if !me.complete {
                break;
            }
        }
        me
    }

    fn tally(&mut self, root: &Object, nodes: &mut usize) {
        let mut stack = vec![root];
        while let Some(object) = stack.pop() {
            *nodes = nodes.saturating_add(1);
            if *nodes > MAX_NODES {
                self.complete = false;
                return;
            }
            match object {
                Object::Ref(r) => {
                    let n = self.counts.entry(*r).or_insert(0);
                    *n = n.saturating_add(1);
                }
                Object::Array(items) => stack.extend(items.iter()),
                Object::Dict(d) => stack.extend(d.iter().map(|(_, v)| v)),
                Object::Stream(s) => stack.extend(s.dict.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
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
            if self.counts.get(&at).copied().unwrap_or(0) > 1 {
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
