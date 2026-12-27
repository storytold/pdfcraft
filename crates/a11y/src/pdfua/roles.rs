//! The role map conditions of PDF/UA-1: types reach a standard type, no circles, no remapped standard type.

use std::collections::{BTreeSet, HashMap, HashSet};

use pdfcraft_cos::Document;

use super::Collected;
use crate::Finding;
use crate::structure::{self, is_standard_1_7};

/// The role map, for PDF/UA-1: every non-standard type, in use or named by an entry, reaches a
/// PDF 1.7 standard type, no entry is part of a circle, and no standard type is remapped.
/// `used_complete` is false when the types in use were collected only in part: 02-001 is then
/// undecided where it found nothing.
pub(super) fn role_map(doc: &Document, used: &BTreeSet<Vec<u8>>, used_complete: bool, c: &mut Collected) {
    if !used_complete {
        c.unsure("02-001");
    }
    let entries = structure::role_map(doc);
    let map = structure::role_names(doc);
    let name = |t: &[u8]| String::from_utf8_lossy(t).into_owned();
    let circles = circles(&map);
    for (key, value) in entries.iter() {
        if is_standard_1_7(key) {
            let to = doc.resolve(value).as_name().map(name).unwrap_or_default();
            c.add("02-004", Finding::worded(None, "Standard structure type {} is remapped to {to}", vec![("{}", name(key)), ("{to}", to)]));
        }
        if circles.contains(key.as_slice()) {
            c.add("02-003", Finding::worded(None, "Role map entry {} leads round in a circle", vec![("{}", name(key))]));
        }
    }
    // A type caught in a circle without a standard type doesn't reach one either.
    let mut reached = HashMap::new();
    let types: BTreeSet<&[u8]> = used.iter().map(Vec::as_slice).chain(entries.iter().map(|(k, _)| k.as_slice())).collect();
    for t in types {
        if !reaches_standard(t, &map, &mut reached) {
            c.add("02-001", Finding::worded(None, "Structure type {} doesn't map to a standard type", vec![("{}", name(t))]));
        }
    }
}

/// The entries that are part of a circle, whether or not a standard type is in it too. Entries
/// that only lead into one are not. Each entry is followed once.
fn circles(map: &HashMap<Vec<u8>, Vec<u8>>) -> HashSet<&[u8]> {
    let mut found = HashSet::new();
    let mut done: HashSet<&[u8]> = HashSet::new();
    for start in map.keys() {
        let mut path: Vec<&[u8]> = Vec::new();
        let mut places: HashMap<&[u8], usize> = HashMap::new();
        let mut t = start.as_slice();
        while !done.contains(t) {
            if let Some(&from) = places.get(t) {
                found.extend(path.iter().skip(from).copied());
                break;
            }
            places.insert(t, path.len());
            path.push(t);
            let Some(next) = map.get(t) else { break };
            t = next;
        }
        done.extend(path);
    }
    found
}

/// Whether the chain from `start` comes to a standard type, which ends it. Every type passed on
/// the way is remembered in `reached`, so the whole map is followed once however many chains share it.
fn reaches_standard<'a>(start: &'a [u8], map: &'a HashMap<Vec<u8>, Vec<u8>>, reached: &mut HashMap<&'a [u8], bool>) -> bool {
    let mut path: Vec<&'a [u8]> = Vec::new();
    let mut t = start;
    let standard = loop {
        if is_standard_1_7(t) {
            break true;
        }
        if let Some(&known) = reached.get(t) {
            break known;
        }
        // Until the chain comes to a standard type it hasn't, so one that comes back here doesn't.
        reached.insert(t, false);
        path.push(t);
        match map.get(t) {
            Some(next) => t = next,
            None => break false,
        }
    };
    if standard {
        reached.extend(path.into_iter().map(|t| (t, true)));
    }
    standard
}
