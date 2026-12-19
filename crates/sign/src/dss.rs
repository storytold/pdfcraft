//! The Document Security Store (ISO 32000-2 §12.8.2.3, formerly A.6.5): a `/DSS` dictionary in
//! the catalog holds certificates and revocation evidence (OCSP responses, CRLs) so signatures
//! stay verifiable offline (PAdES B-LT), and `/VRI` indexes the evidence per signature.
//!
//! Evidence is caller-supplied DER for now: validating OCSP responses and CRLs themselves is
//! the remaining piece of the LTV plan. Embedding never rewrites signed bytes — it appends an
//! incremental update, which the change classifier treats as a permitted "document security
//! store" change.

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream};
use std::collections::HashSet;

use crate::SignError;

/// Revocation evidence to embed, as DER blobs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub certs: Vec<Vec<u8>>,
    pub ocsps: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
}

/// Uppercase-hex SHA-1 of a signature's `/Contents` — the `/VRI` key convention.
fn vri_key(contents: &[u8]) -> String {
    crate::keys::DigestAlg::Sha1.digest(&[contents]).iter().map(|b| format!("{b:02X}")).collect()
}

/// Merge `evidence` into the catalog's `/DSS` (deduplicating byte-identical blobs against any
/// existing store), add `/VRI` entries for every signature in the file, and return the file
/// written incrementally. What the store already lists stays listed, by the same objects, so a
/// signature that covers the store is not broken by the update.
pub fn embed(doc: &Document, evidence: &Evidence) -> Result<Vec<u8>, SignError> {
    let mut doc = doc.clone();
    let root = doc.root().ok_or_else(|| SignError::Pdf("the document has no catalog".into()))?;
    let existing = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").cloned()).map(|d| doc.resolve(&d)).and_then(|d| d.as_dict().cloned());

    // What is already in the store, so the update only appends new bytes.
    let mut certs: Vec<Vec<u8>> = Vec::new();
    let mut ocsps: Vec<Vec<u8>> = Vec::new();
    let mut crls: Vec<Vec<u8>> = Vec::new();
    if let Some(d) = &existing {
        let mut budget = MAX_EXISTING_EVIDENCE;
        // Shared by the three reads: a stream listed under two keys is decoded and charged once.
        let mut decoded = std::collections::HashMap::new();
        pull(&doc, d, b"Certs", &mut certs, &mut budget, &mut decoded)?;
        pull(&doc, d, b"OCSPs", &mut ocsps, &mut budget, &mut decoded)?;
        pull(&doc, d, b"CRLs", &mut crls, &mut budget, &mut decoded)?;
    }
    // What the store lists now, each entry as it is: a signature that covers the store keeps
    // every one of them, so the update lists them again rather than copies of their bytes.
    let listed = |key: &[u8]| -> Vec<Object> {
        existing.as_ref().and_then(|d| d.get(key)).map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default()
    };
    let (mut cert_refs, mut ocsp_refs, mut crl_refs) = (listed(b"Certs"), listed(b"OCSPs"), listed(b"CRLs"));
    let add = |list: &mut Vec<Vec<u8>>, blob: &[u8]| {
        if !list.iter().any(|b| b.as_slice() == blob) {
            list.push(blob.to_vec());
        }
    };
    let held = (certs.len(), ocsps.len(), crls.len());
    for c in &evidence.certs {
        add(&mut certs, c);
    }
    for o in &evidence.ocsps {
        add(&mut ocsps, o);
    }
    for c in &evidence.crls {
        add(&mut crls, c);
    }
    if certs.is_empty() && ocsps.is_empty() && crls.is_empty() {
        return Err(SignError::Pdf("no evidence to embed".into()));
    }
    // New objects for what we are adding, after what the store already lists; VRI points at the
    // union.
    cert_refs.extend(certs[held.0..].iter().map(|c| Object::Ref(embed_stream(&mut doc, c))));
    ocsp_refs.extend(ocsps[held.1..].iter().map(|o| Object::Ref(embed_stream(&mut doc, o))));
    crl_refs.extend(crls[held.2..].iter().map(|c| Object::Ref(embed_stream(&mut doc, c))));

    // The store's other entries are kept as they are; the lists and `/VRI` are written below.
    let mut dss = existing.clone().unwrap_or_default();
    for (key, value) in [(&b"Type"[..], "DSS"), (b"Filter", "Adobe.PPKLite")] {
        if !dss.contains(key) {
            dss.set(key.to_vec(), Object::name(value));
        }
    }
    // Each list is one indirect array the store and every signature's VRI entry point to, so the
    // output does not grow with signatures times evidence.
    let shared = |doc: &mut Document, refs: Vec<Object>| (Object::Ref(doc.add(Object::Array(refs.clone()))), refs);
    let cert_list = shared(&mut doc, cert_refs);
    let ocsp_list = (!ocsp_refs.is_empty()).then(|| shared(&mut doc, ocsp_refs));
    let crl_list = (!crl_refs.is_empty()).then(|| shared(&mut doc, crl_refs));
    dss.set(b"Certs".to_vec(), cert_list.0.clone());
    if let Some(l) = &ocsp_list {
        dss.set(b"OCSPs".to_vec(), l.0.clone());
    }
    if let Some(l) = &crl_list {
        dss.set(b"CRLs".to_vec(), l.0.clone());
    }
    // Keep any existing /VRI entries, then cover every signature in the file.
    let mut vri =
        existing.as_ref().and_then(|d| d.get(b"VRI").cloned()).map(|v| doc.resolve(&v)).and_then(|v| v.as_dict().cloned()).unwrap_or_default();
    for contents in crate::pdf::signature_contents(&doc) {
        let key = vri_key(&contents).into_bytes();
        // An entry the store already holds for this signature keeps everything it says (its
        // `/TU`, its `/TS`, evidence of its own), so a signature that covers the store still
        // sees it there; its lists only gain the store's (review of #7041).
        let mut e = vri.get(&key).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
        if !e.contains(b"Type") {
            e.set(b"Type".to_vec(), Object::name("VRI"));
        }
        for (k, list) in [(&b"Cert"[..], Some(&cert_list)), (b"OCSP", ocsp_list.as_ref()), (b"CRL", crl_list.as_ref())] {
            if let Some((list, refs)) = list {
                let merged = merge_list(&doc, e.get(k), list, refs);
                e.set(k.to_vec(), merged);
            }
        }
        vri.set(key, Object::Dict(e));
    }
    if !vri.is_empty() {
        dss.set(b"VRI".to_vec(), Object::Dict(vri));
    }
    let dss_ref = doc.add(Object::Dict(dss));
    doc.update_dict(root, |c| c.set(b"DSS".to_vec(), Object::Ref(dss_ref)))?;
    // What the user removed again before this (a cleared redaction mark) stays out of the file,
    // as in a save; the store and everything in it are reachable from the catalog.
    Ok(pdfcraft_cos::write_incremental(&doc, &SaveOptions { drop_unlinked: true, ..SaveOptions::default() })?)
}

/// A `/VRI` entry's list `held` (if any) joined with the store's shared list `list`, whose
/// elements are `refs`: the shared list itself when it already holds every element of `held` and
/// is no shorter, else `held` as it was followed by what the shared list adds. A signed list only
/// grows, so one that repeats an element keeps its length (review of #7041). A `held` that is no
/// list is kept as it is. Elements are matched by reference, in linear time.
fn merge_list(doc: &Document, held: Option<&Object>, list: &Object, refs: &[Object]) -> Object {
    let Some(held) = held else { return list.clone() };
    let Some(items) = doc.resolve(held).as_array().cloned() else { return held.clone() };
    let listed: HashSet<ObjRef> = refs.iter().filter_map(Object::as_ref).collect();
    if items.len() <= refs.len() && items.iter().all(|h| h.as_ref().is_some_and(|r| listed.contains(&r))) {
        return list.clone();
    }
    let kept: HashSet<ObjRef> = items.iter().filter_map(Object::as_ref).collect();
    let mut merged = items;
    merged.extend(refs.iter().filter(|r| r.as_ref().is_none_or(|r| !kept.contains(&r))).cloned());
    Object::Array(merged)
}

/// Store one DER blob as a `/Type /Embed` stream.
fn embed_stream(doc: &mut Document, blob: &[u8]) -> pdfcraft_cos::ObjRef {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Embed"));
    doc.add(Object::Stream(Stream::from_raw(d, blob.to_vec())))
}

/// Most decoded bytes of the store's existing evidence one [`embed`] reads. The store is rewritten
/// as a union, so what is there has to be read; a file whose evidence is larger than this is
/// refused rather than extended, never silently trimmed.
const MAX_EXISTING_EVIDENCE: usize = 256 << 20;

/// Pull the raw bytes of an existing DSS array into `into`, each stream once (however often the
/// array lists it) and each distinct content once, spending the decoded size from `budget`.
fn pull(
    doc: &Document,
    dss: &Dict,
    key: &[u8],
    into: &mut Vec<Vec<u8>>,
    budget: &mut usize,
    decoded: &mut std::collections::HashMap<pdfcraft_cos::ObjRef, Vec<u8>>,
) -> Result<(), SignError> {
    let Some(a) = dss.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()) else {
        return Ok(());
    };
    let mut seen_refs = std::collections::HashSet::new();
    let mut seen_content: std::collections::HashSet<Vec<u8>> = into.iter().map(|b| crate::keys::DigestAlg::Sha256.digest(&[b.as_slice()])).collect();
    for item in a {
        if item.as_ref().is_some_and(|r| !seen_refs.insert(r)) {
            continue;
        }
        // A stream another DSS array already read is reused: it is neither decoded again nor
        // charged twice, so a store that lists the same evidence under two keys still fits.
        let bytes = match item.as_ref().and_then(|r| decoded.get(&r).cloned()) {
            Some(bytes) => bytes,
            None => {
                let o = doc.resolve(&item);
                let Object::Stream(s) = &*o else { continue };
                let too_big = || SignError::Pdf("the document's existing validation data is too large to extend".into());
                match s.decoded_within(*budget) {
                    Ok(bytes) => {
                        *budget = budget.checked_sub(bytes.len()).ok_or_else(too_big)?;
                        if let Some(r) = item.as_ref() {
                            decoded.insert(r, bytes.clone());
                        }
                        bytes
                    }
                    // The allowance is spent: refuse, rather than drop evidence the store holds.
                    Err(e) if e.to_string().contains("exceeds the limit") => return Err(too_big()),
                    // Not decodable at all: skipped, as before.
                    Err(_) => continue,
                }
            }
        };
        if seen_content.insert(crate::keys::DigestAlg::Sha256.digest(&[bytes.as_slice()])) {
            into.push(bytes);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(blobs: &[&[u8]], listed: &[usize]) -> (Document, Dict) {
        let mut doc = Document::new_empty();
        let refs: Vec<_> = blobs.iter().map(|b| doc.add(Object::Stream(Stream::from_raw(Dict::new(), b.to_vec())))).collect();
        let mut dss = Dict::new();
        dss.set(b"Certs".to_vec(), Object::Array(listed.iter().map(|i| Object::Ref(refs[*i])).collect()));
        (doc, dss)
    }

    #[test]
    fn a_stream_listed_many_times_is_read_once_and_the_decoded_size_is_spent() {
        let (doc, dss) = store(&[&[1; 100], &[1; 100], &[2; 50]], &[0, 0, 0, 1, 2, 2]);
        let mut out = Vec::new();
        let mut budget = 1000;
        pull(&doc, &dss, b"Certs", &mut out, &mut budget, &mut std::collections::HashMap::new()).unwrap();
        // Two distinct streams are listed with the same bytes: one copy; the repeats were not read.
        assert_eq!(out, [vec![1; 100], vec![2; 50]]);
        assert_eq!(budget, 1000 - 100 - 100 - 50);
        // Past the allowance the store is refused, not trimmed.
        let mut budget = 120;
        assert!(pull(&doc, &dss, b"Certs", &mut Vec::new(), &mut budget, &mut std::collections::HashMap::new()).is_err());
    }

    /// From review on #7041: a signature's `/VRI` list that names one certificate twice, joined
    /// with a store that lists it once, keeps every element it held, so the signed list only grows.
    #[test]
    fn a_vri_list_with_a_repeat_keeps_its_length() {
        let mut doc = Document::new_empty();
        let a = Object::Ref(doc.add(Object::Stream(Stream::from_raw(Dict::new(), vec![1]))));
        let list = Object::Ref(doc.add(Object::Array(vec![a.clone()])));
        let held = Object::Array(vec![a.clone(), a.clone()]);
        let merged = merge_list(&doc, Some(&held), &list, std::slice::from_ref(&a));
        let merged = doc.resolve(&merged);
        let merged = merged.as_array().unwrap();
        assert!(merged.len() >= 2, "the signed list shrank: {merged:?}");
        assert!(merged.iter().all(|m| *m == a));
        // A list the store already holds whole becomes the shared one.
        assert_eq!(merge_list(&doc, Some(&Object::Array(vec![a.clone()])), &list, std::slice::from_ref(&a)), list);
    }
}
