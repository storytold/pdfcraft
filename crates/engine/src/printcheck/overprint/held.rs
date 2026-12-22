//! Objects the walk holds without copying them.

use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

static NULL: Object = Object::Null;

/// An object held without a copy: what the document shares for a reference, or a direct object
/// reached by `steps` inside one the document shares or one the walk borrows. A reference met on
/// the way is followed; a direct value never is copied, however large.
#[derive(Clone)]
pub(super) struct Held<'a> {
    root: Root<'a>,
    steps: Arc<[Step]>,
}

#[derive(Clone)]
enum Root<'a> {
    Shared(Arc<Object>),
    Borrowed(&'a Object),
}

/// A dictionary's (or a stream dictionary's) key, or an array's place.
#[derive(Clone)]
enum Step {
    Key(Vec<u8>),
    At(usize),
}

impl<'a> Held<'a> {
    pub(super) fn shared(o: Arc<Object>) -> Held<'a> {
        Held { root: Root::Shared(o), steps: Arc::from([]) }
    }

    /// `o`, followed when it is a reference, borrowed when it is direct.
    pub(super) fn of(doc: &Document, o: &'a Object) -> Held<'a> {
        match o {
            Object::Ref(_) => Held::shared(doc.resolve(o)),
            direct => Held { root: Root::Borrowed(direct), steps: Arc::from([]) },
        }
    }

    /// The object held; null where a step no longer leads anywhere.
    pub(super) fn get(&self) -> &Object {
        let mut o = match &self.root {
            Root::Shared(o) => &**o,
            Root::Borrowed(o) => *o,
        };
        for step in self.steps.iter() {
            let next = match step {
                Step::Key(k) => o.as_dict().and_then(|d| d.get(k)),
                Step::At(i) => o.as_array().and_then(|a| a.get(*i)),
            };
            o = next.unwrap_or(&NULL);
        }
        o
    }

    /// The value of the dictionary held at `key`.
    pub(super) fn key(&self, doc: &Document, key: &[u8]) -> Option<Held<'a>> {
        let v = self.get().as_dict()?.get(key)?;
        Some(self.follow(doc, v, Step::Key(key.to_vec())))
    }

    /// The element of the array held at `i`.
    pub(super) fn at(&self, doc: &Document, i: usize) -> Option<Held<'a>> {
        let v = self.get().as_array()?.get(i)?;
        Some(self.follow(doc, v, Step::At(i)))
    }

    /// `v`, found at `step` in what is held.
    fn follow(&self, doc: &Document, v: &Object, step: Step) -> Held<'a> {
        if let Object::Ref(_) = v {
            return Held::shared(doc.resolve(v));
        }
        let steps = self.steps.iter().cloned().chain(std::iter::once(step)).collect();
        Held { root: self.root.clone(), steps }
    }
}
