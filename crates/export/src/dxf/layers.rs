// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Optional content: the groups the file's default configuration switches off, and whether a
//! group or membership dictionary (`/OC`) hides what it marks. A visibility expression (`/VE`)
//! is not evaluated: what it marks is taken as visible.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most groups read from the configuration's arrays.
const MAX_GROUPS: usize = 100_000;

#[derive(Debug, Default)]
pub(crate) struct Layers {
    off: HashSet<ObjRef>,
}

impl Layers {
    /// The groups off in the default configuration (`/BaseState` and the `/ON` and `/OFF`
    /// arrays); none when the file has no optional content.
    pub(crate) fn read(doc: &Document) -> Self {
        let mut layers = Self::default();
        let root = doc.trailer().get(b"Root").map(|r| doc.resolve(r));
        let props = root.as_ref().and_then(|r| r.as_dict()).and_then(|d| d.get(b"OCProperties")).map(|p| doc.resolve(p));
        let Some(props) = props.as_ref().and_then(|p| p.as_dict()) else { return layers };
        let config = props.get(b"D").map(|d| doc.resolve(d));
        let Some(config) = config.as_ref().and_then(|c| c.as_dict()) else { return layers };
        let refs = |d: &Dict, key: &[u8]| -> Vec<ObjRef> {
            let a = d.get(key).map(|o| doc.resolve(o));
            a.as_ref().and_then(|a| a.as_array()).map(|a| a.iter().take(MAX_GROUPS).filter_map(Object::as_ref).collect()).unwrap_or_default()
        };
        let base_off = config.get(b"BaseState").map(|b| doc.resolve(b)).is_some_and(|b| b.as_name() == Some(b"OFF".as_slice()));
        if base_off {
            let on: HashSet<ObjRef> = refs(config, b"ON").into_iter().collect();
            layers.off = refs(props, b"OCGs").into_iter().filter(|g| !on.contains(g)).collect();
        } else {
            layers.off = refs(config, b"OFF").into_iter().collect();
        }
        layers
    }

    /// Whether the group or membership dictionary `oc` is switched off.
    pub(crate) fn hides(&self, doc: &Document, oc: &Object) -> bool {
        if self.off.is_empty() {
            return false;
        }
        if oc.as_ref().is_some_and(|r| self.off.contains(&r)) {
            return true;
        }
        let d = doc.resolve(oc);
        let Some(d) = d.as_dict() else { return false };
        if d.name(b"Type") != Some(b"OCMD".as_slice()) {
            return false;
        }
        let groups: Vec<ObjRef> = match d.get(b"OCGs") {
            Some(o) => match &*doc.resolve(o) {
                Object::Array(a) => a.iter().take(MAX_GROUPS).filter_map(Object::as_ref).collect(),
                _ => o.as_ref().into_iter().collect(),
            },
            None => return false,
        };
        if groups.is_empty() {
            return false;
        }
        let on = |g: &ObjRef| !self.off.contains(g);
        match d.name(b"P") {
            Some(b"AllOn") => !groups.iter().all(on),
            Some(b"AnyOff") => groups.iter().all(on),
            Some(b"AllOff") => groups.iter().any(on),
            _ => !groups.iter().any(on),
        }
    }
}
