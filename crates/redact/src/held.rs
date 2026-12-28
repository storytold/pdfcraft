//! Looking up a resource where it is.

use std::ops::Deref;
use std::sync::{Arc, LazyLock};

use pdfcraft_cos::{Dict, Document, Object};

/// The dictionary under a key of a resource dictionary, empty when there is none. One written in the
/// resources isn't copied: a page's can list many thousands of entries, and each of the forms without
/// resources of their own draws through it.
pub(crate) enum Held<'a> {
    Here(&'a Dict),
    Object(Arc<Object>),
}

impl<'a> Held<'a> {
    pub(crate) fn of(doc: &Document, resources: &'a Dict, key: &[u8]) -> Self {
        match resources.get(key) {
            Some(Object::Dict(dict)) => Self::Here(dict),
            Some(entry) => Self::Object(doc.resolve(entry)),
            None => Self::Object(Arc::new(Object::Null)),
        }
    }
}

impl Deref for Held<'_> {
    type Target = Dict;

    fn deref(&self) -> &Dict {
        static EMPTY: LazyLock<Dict> = LazyLock::new(Dict::new);
        match self {
            Self::Here(dict) => dict,
            Self::Object(object) => object.as_dict().unwrap_or(&EMPTY),
        }
    }
}
