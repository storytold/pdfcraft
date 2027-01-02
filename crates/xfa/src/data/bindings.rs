//! A saved binding context preserves established references across reopening without
//! rewriting the authored XFA template or adding private nodes to the exported data.
//! The record contains paths only and is tied to the exact XDP packets; an external
//! data/template edit invalidates it. A PDF-supplied record is checked against the
//! template and actual data, not treated as an authority for arbitrary paths.

use super::{DataPath, Dict, Document, Object, PdfString, Template, XfaError};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(crate) const BINDINGS_KEY: &[u8] = b"PCXfaBindings";
const MAX_PATH_BYTES: usize = 64 << 20;
type Bindings = BTreeMap<DataPath, DataPath>;

fn fingerprint(xdp: &str) -> String {
    let hex = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for b in Sha256::digest(xdp.as_bytes()) {
        result.push(char::from(hex[(b >> 4) as usize]));
        result.push(char::from(hex[(b & 15) as usize]));
    }
    result
}

fn encode_path(path: &DataPath) -> Object {
    Object::Array(path.iter().flat_map(|(name, index)| [Object::String(PdfString::text(name)), Object::Int(*index as i64)]).collect())
}

fn decode_path(obj: &Object, budget: &mut usize) -> Option<DataPath> {
    let parts = obj.as_array()?;
    if parts.is_empty() || parts.len() % 2 != 0 || parts.len() > 2 * crate::data::MAX_DEPTH {
        return None;
    }
    parts
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let name = pair[0].as_string()?.to_text();
            let Object::Int(index) = pair[1] else { return None };
            let index = usize::try_from(index).ok().filter(|i| *i < super::MAX_INDEX)?;
            *budget = budget.checked_sub(name.len().saturating_add(std::mem::size_of::<(String, usize)>()))?;
            (!name.is_empty()).then_some((name, index))
        })
        .collect()
}

pub(crate) fn saved_bindings(doc: &Document, tpl: &Template, xdp: &str) -> Option<Bindings> {
    let (_, acro) = crate::script::acroform(doc)?;
    let record = doc.resolve(acro.get(BINDINGS_KEY)?);
    let record = record.as_dict()?;
    if record.get(b"Digest")?.as_string()?.to_text() != fingerprint(xdp) {
        return None;
    }
    let entries = record.get(b"Paths")?.as_array()?;
    if entries.len() > crate::script::MAX_FORM_NODES {
        return None;
    }
    let mut budget = MAX_PATH_BYTES;
    let mut map = BTreeMap::new();
    for entry in entries {
        let pair = entry.as_array()?;
        if pair.len() != 2 {
            return None;
        }
        let source = decode_path(&pair[0], &mut budget)?;
        let target = decode_path(&pair[1], &mut budget)?;
        if map.insert(source, target).is_some() {
            return None;
        }
    }
    super::resolve_data_refs_for(tpl, xdp, Some(&map)).is_ok_and(|validated| validated == map).then_some(map)
}

/// Preserve an established binding context only when the current packets are insufficient
/// to reconstruct it. Call after password cleanup: neither saved paths nor the digest retain
/// typed password values. Returns whether the document graph changed.
pub fn persist_binding_context(doc: &mut Document, tpl: &Template) -> Result<bool, XfaError> {
    let Some((acro_ref, mut acro)) = crate::script::acroform(doc) else { return Ok(false) };
    let Some(packets) = crate::read_packets(doc)? else { return Ok(false) };
    let xdp = &packets.xdp;
    let fresh = super::resolve_data_refs(tpl, xdp);
    if fresh == tpl.data_refs {
        if !acro.contains(BINDINGS_KEY) {
            return Ok(false);
        }
        acro.remove(BINDINGS_KEY);
    } else {
        if saved_bindings(doc, tpl, xdp).as_ref() == Some(&tpl.data_refs) {
            return Ok(false);
        }
        // Refuse to save a mismatched context rather than silently bind the wrong data
        // after reopening. This also catches an inconsistent mapping after structural edits.
        if super::resolve_data_refs_for(tpl, xdp, Some(&tpl.data_refs))? != tpl.data_refs {
            return Err(XfaError::Malformed("the established XFA data binding context does not match the saved data".into()));
        }
        let mut record = Dict::new();
        record.set(b"Digest".to_vec(), Object::String(PdfString::text(&fingerprint(xdp))));
        record.set(
            b"Paths".to_vec(),
            Object::Array(tpl.data_refs.iter().map(|(from, to)| Object::Array(vec![encode_path(from), encode_path(to)])).collect()),
        );
        acro.set(BINDINGS_KEY.to_vec(), Object::Dict(record));
    }
    match acro_ref {
        Some(r) => doc.set(r, Object::Dict(acro)),
        None => {
            let root = doc.root().ok_or(XfaError::NotXfa)?;
            doc.update_dict(root, |c| c.set(b"AcroForm".to_vec(), Object::Dict(acro)))?;
        }
    }
    Ok(true)
}
