//! The role map conditions of PDF/UA-1: types reach a standard type, no circles, no remapped standard type.

use std::collections::{BTreeSet, HashMap, HashSet};

use pdfcraft_cos::Document;

use super::Collected;
use crate::Finding;
use crate::structure::{self, is_standard_1_7};

/// The role map, for PDF/UA-1: every non-standard type in use reaches a PDF 1.7 standard type, no
/// entry leads round in a circle, and no standard type is remapped.
pub(super) fn role_map(doc: &Document, used: &BTreeSet<Vec<u8>>, c: &mut Collected) {
    let entries = structure::role_map(doc);
    // The map read once into a table, so following a chain costs a lookup a step.
    let map: HashMap<Vec<u8>, Vec<u8>> = entries.iter().filter_map(|(k, v)| doc.resolve(v).as_name().map(|v| (k.clone(), v.to_vec()))).collect();
    let name = |t: &[u8]| String::from_utf8_lossy(t).into_owned();
    let mut ends = HashMap::new();
    for (key, value) in entries.iter() {
        if is_standard_1_7(key) {
            let to = doc.resolve(value).as_name().map(name).unwrap_or_default();
            c.add("02-004", Finding::worded(None, "Standard structure type {} is remapped to {to}", vec![("{}", name(key)), ("{to}", to)]));
        } else if chain_end(key, &map, &mut ends) == End::Circle {
            c.add("02-003", Finding::worded(None, "Role map entry {} leads round in a circle", vec![("{}", name(key))]));
        }
    }
    // A type caught in a circle doesn't reach a standard type either.
    for t in used {
        if chain_end(t, &map, &mut ends) != End::Standard {
            c.add("02-001", Finding::worded(None, "Structure type {} doesn't map to a standard type", vec![("{}", name(t))]));
        }
    }
}

/// Where a chain of role-map entries ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Standard,
    Nowhere,
    /// The entry is part of a circle.
    Circle,
    /// The entry is not in a circle itself, but its chain runs into one.
    IntoCircle,
}

/// Where the chain from `start` ends. Every type passed on the way is remembered in `ends`, so the
/// whole map is followed once however many chains share it: the types that form a circle as
/// [`End::Circle`], those that only lead into one as [`End::IntoCircle`], the others with the end
/// their chain reaches.
fn chain_end(start: &[u8], map: &HashMap<Vec<u8>, Vec<u8>>, ends: &mut HashMap<Vec<u8>, End>) -> End {
    let mut path: Vec<Vec<u8>> = Vec::new();
    let mut on_path: HashSet<Vec<u8>> = HashSet::new();
    let mut t = start.to_vec();
    // The end of the chain, and where on `path` a circle closes, if it does.
    let (end, circle_from) = loop {
        if is_standard_1_7(&t) {
            break (End::Standard, None);
        }
        if let Some(&end) = ends.get(&t) {
            // A type followed before. Reached from another type, a circle is one that type only
            // leads into; `start` itself keeps what it was found to be.
            let end = if end == End::Circle && !path.is_empty() { End::IntoCircle } else { end };
            break (end, None);
        }
        if !on_path.insert(t.clone()) {
            break (End::IntoCircle, path.iter().position(|p| *p == t));
        }
        path.push(t.clone());
        match map.get(&t) {
            Some(next) => t = next.clone(),
            None => break (End::Nowhere, None),
        }
    };
    let mut result = end;
    for (i, t) in path.into_iter().enumerate() {
        let e = if circle_from.is_some_and(|from| i >= from) { End::Circle } else { end };
        if i == 0 {
            result = e;
        }
        ends.insert(t, e);
    }
    result
}
