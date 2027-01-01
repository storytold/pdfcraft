use std::rc::Rc;

use super::changes::classify_changes;
use super::listing::{DigestCache, Field, list, nums, sig_fields, text};
use super::locks::{Locked, locked_fields};
use super::types::{Detail, Fill, Modification, Status, TrustSource, TrustStore, kind};
use super::{
    Certificate, Dict, DigestAlg, Document, HashMap, HashSet, ObjRef, Object, SignError, SignatureInfo, SignedData, Time, build_chain,
    build_chain_noted,
};

/// Inputs and output target for validating one signature or document timestamp.
pub(super) struct SignatureValidation<'a> {
    pub(super) doc: &'a Document,
    pub(super) bytes: &'a [u8],
    pub(super) trust: &'a TrustStore,
    pub(super) field: Option<&'a Field>,
    pub(super) stamp_ref: Option<ObjRef>,
    pub(super) info: &'a mut SignatureInfo,
    pub(super) cache: &'a DigestCache,
    pub(super) value_ref: Option<ObjRef>,
    pub(super) value_cache: Option<&'a mut ValidationCache>,
}

/// Parsed signed revision and its walked signature fields, cached per byte offset for one listing.
struct RevisionFields {
    doc: Document,
    fields: Vec<Field>,
    /// Field index by `ObjRef` (`None` means ambiguous: two or more fields share the ref).
    by_ref: HashMap<ObjRef, Option<usize>>,
    /// Field index by name for direct fields without an `ObjRef` (`None` means ambiguous).
    by_name: HashMap<String, Option<usize>>,
    /// Field indices grouped by the byte offset where their signature's `/ByteRange` ends.
    by_end: HashMap<usize, Vec<usize>>,
}

impl RevisionFields {
    fn new(doc: Document, fields: Vec<Field>) -> Self {
        let mut by_ref: HashMap<ObjRef, Option<usize>> = HashMap::new();
        let mut by_name: HashMap<String, Option<usize>> = HashMap::new();
        let mut by_end: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, f) in fields.iter().enumerate() {
            match f.r {
                Some(r) => {
                    by_ref.entry(r).and_modify(|slot| *slot = None).or_insert(Some(i));
                }
                None => {
                    by_name.entry(f.name.clone()).and_modify(|slot| *slot = None).or_insert(Some(i));
                }
            }
            if let Some(v) = f.signature(&doc)
                && let Some(b) = nums(&doc, &v, b"ByteRange")
                && b.len() == 4
            {
                let sum = b[2] + b[3];
                if sum.is_finite() && sum >= 0.0 && sum.fract() == 0.0 && sum <= usize::MAX as f64 {
                    by_end.entry(sum as usize).or_default().push(i);
                }
            }
        }
        Self { doc, fields, by_ref, by_name, by_end }
    }

    /// The unique field index matching `field_ref`, or matching `name` only when neither side has
    /// an object reference. Ambiguous matches return `None`.
    fn find_index(&self, field_ref: Option<ObjRef>, name: &str) -> Option<usize> {
        match field_ref {
            Some(want) => self.by_ref.get(&want).copied().flatten(),
            None => self.by_name.get(name).copied().flatten(),
        }
    }

    /// Indices of fields whose signature ends at `covered`.
    fn ending_indices(&self, covered: usize) -> &[usize] {
        self.by_end.get(&covered).map_or(&[], Vec::as_slice)
    }

    /// `f` with its signature value, when that signature ends the revision at `covered`.
    fn ending<'a>(&self, f: &'a Field, covered: usize) -> Option<(&'a Field, Dict)> {
        let v = f.signature(&self.doc)?;
        nums(&self.doc, &v, b"ByteRange").is_some_and(|b| b.len() == 4 && b[2] + b[3] == covered as f64).then_some((f, v))
    }

    /// Locate the signature or standalone timestamp dictionary in this revision using its indexes.
    fn find_sig(&self, field: Option<&Field>, stamp_ref: Option<ObjRef>) -> Option<MatchedSig> {
        if let Some(f) = field {
            let found = &self.fields[self.find_index(f.r, &f.name)?];
            let v_ref = found.dict.get(b"V").and_then(Object::as_ref);
            Some(MatchedSig { field_ref: found.r, v_ref, dict: found.signature(&self.doc)? })
        } else if let Some(r) = stamp_ref {
            find_sig_in_revision(&self.doc, &[], None, Some(r))
        } else {
            None
        }
    }
}

/// Compact signature-field lookup entry kept for revisions past [`MAX_KEPT_REVISIONS`], so
/// repeated lookups for fields sharing a revision do not walk the whole form again.
struct FieldSummary {
    r: Option<ObjRef>,
    name: String,
    v_ref: Option<ObjRef>,
    direct_v: Option<Dict>,
}

/// Per-listing cache shared across signature fields: verified value outcomes keyed by the matched
/// signature dict's `(ObjRef, covered)`, bounded opened revision snapshots, and compact field
/// summaries keyed by revision end offset.
#[derive(Default)]
pub(super) struct ValidationCache {
    values: HashMap<(ObjRef, usize), ValueCheck>,
    /// The revisions opened last, by end offset, the latest last.
    revisions: Vec<(usize, Option<Rc<RevisionFields>>)>,
    revision_summaries: HashMap<usize, Option<Rc<Vec<FieldSummary>>>>,
}

/// Most opened revisions one listing keeps, each a copy of the file up to its end. The last used ones are
/// kept, since fields that share a signature ask for the same one; the others are opened again when needed, reusing
/// their compact field summaries.
const MAX_KEPT_REVISIONS: usize = 8;

fn summarize_fields(doc: &Document, fields: &[Field]) -> Vec<FieldSummary> {
    fields
        .iter()
        .map(|f| {
            let v_ref = f.dict.get(b"V").and_then(Object::as_ref);
            let direct_v = if v_ref.is_none() { f.signature(doc) } else { None };
            FieldSummary { r: f.r, name: f.name.clone(), v_ref, direct_v }
        })
        .collect()
}

fn find_sig_in_summary(rev: &Document, summaries: &[FieldSummary], field: &Field) -> Option<MatchedSig> {
    let mut matched = summaries.iter().filter(|of| match field.r {
        Some(want) => of.r == Some(want),
        None => of.r.is_none() && of.name == field.name,
    });
    let found = matched.next()?;
    if matched.next().is_some() {
        return None;
    }
    let dict = match (found.v_ref, &found.direct_v) {
        (Some(r), _) => rev.try_get(r.num).ok().and_then(|o| o.as_dict().cloned())?,
        (None, Some(d)) => d.clone(),
        (None, None) => return None,
    };
    Some(MatchedSig { field_ref: found.r, v_ref: found.v_ref, dict })
}

impl ValidationCache {
    fn revision_fields(&mut self, doc: &Document, bytes: &[u8], cache: &DigestCache, end: usize) -> Option<Rc<RevisionFields>> {
        let loaded = match self.revisions.iter().position(|(at, _)| *at == end) {
            Some(i) => self.revisions.remove(i).1,
            None => cache.revision(doc, bytes, end).map(|rev| {
                let fields = sig_fields(&rev);
                Rc::new(RevisionFields::new(rev, fields))
            }),
        };
        self.revision_summaries.entry(end).or_insert_with(|| loaded.as_ref().map(|r| Rc::new(summarize_fields(&r.doc, &r.fields))));
        if self.revisions.len() >= MAX_KEPT_REVISIONS {
            self.revisions.remove(0);
        }
        self.revisions.push((end, loaded.clone()));
        loaded
    }

    /// Match `field` or `stamp_ref` in the revision ending at `end`, reusing a cached full
    /// revision snapshot or its compact field summary so revisions past [`MAX_KEPT_REVISIONS`] do
    /// not re-walk the form for every field.
    fn match_in_revision(
        &mut self,
        doc: &Document,
        bytes: &[u8],
        cache: &DigestCache,
        field: Option<&Field>,
        stamp_ref: Option<ObjRef>,
        end: usize,
    ) -> Option<(Document, MatchedSig)> {
        if let Some((_, entry)) = self.revisions.iter().find(|(at, _)| *at == end) {
            let rev = entry.as_ref()?;
            let matched = rev.find_sig(field, stamp_ref)?;
            return Some((rev.doc.clone(), matched));
        }
        if let Some(f) = field {
            if let Some(entry) = self.revision_summaries.get(&end) {
                let summaries = entry.as_ref()?;
                let has_match = {
                    let mut matched = summaries.iter().filter(|of| match f.r {
                        Some(want) => of.r == Some(want),
                        None => of.r.is_none() && of.name == f.name,
                    });
                    matched.next().is_some() && matched.next().is_none()
                };
                if !has_match {
                    return None;
                }
                let rev_doc = cache.revision(doc, bytes, end)?;
                let matched = find_sig_in_summary(&rev_doc, summaries, f)?;
                return Some((rev_doc, matched));
            }
            let rev = self.revision_fields(doc, bytes, cache, end)?;
            let matched = rev.find_sig(Some(f), stamp_ref)?;
            return Some((rev.doc.clone(), matched));
        }
        let rev_doc = cache.revision(doc, bytes, end)?;
        let matched = find_sig_in_revision(&rev_doc, &[], None, stamp_ref)?;
        Some((rev_doc, matched))
    }
}

/// The revision ending at `end`, with its signature fields when `field` is to be found among them: a standalone
/// timestamp is looked up by its object, so its revision's form is not walked.
fn load_revision_fields(
    doc: &Document,
    bytes: &[u8],
    cache: &DigestCache,
    vc: &mut Option<&mut ValidationCache>,
    field: Option<&Field>,
    end: usize,
) -> Option<Rc<RevisionFields>> {
    if let Some(vc) = vc.as_deref_mut() {
        vc.revision_fields(doc, bytes, cache, end)
    } else {
        cache.revision(doc, bytes, end).map(|rev| {
            let fields = if field.is_some() { sig_fields(&rev) } else { Vec::new() };
            Rc::new(RevisionFields::new(rev, fields))
        })
    }
}

/// Signature or timestamp dictionary matched inside a signed revision, together with its owning
/// field reference and indirect `/V` reference when present.
struct MatchedSig {
    field_ref: Option<ObjRef>,
    v_ref: Option<ObjRef>,
    dict: Dict,
}

/// Cached per-`/V` validation state reused within one listing only after a field has been matched
/// to that value's signed revision. Field-dependent checks (revision lookup and locks) always run
/// per field.
pub(super) enum ValueCheck {
    /// Validation finished before change/lock checks (invalid/corrupt/unsupported signature value).
    Early(Box<SignatureInfo>),
    /// Crypto, chain, trust, revocation, and base change classification completed; only per-field
    /// locks and final status/detail assembly remain.
    Finished(Box<FinishedValue>),
}

/// Value-level outcome kept for [`ValueCheck::Finished`].
pub(super) struct FinishedValue {
    base: SignatureInfo,
    base_modification: Modification,
    revocation: DssRevocation,
    trusted: bool,
    anchor: Option<(String, TrustSource)>,
    unverified_time: Option<Time>,
    refused: bool,
}

fn copy_value_fields(dst: &mut SignatureInfo, src: &SignatureInfo) {
    dst.signer.clone_from(&src.signer);
    dst.certificate.clone_from(&src.certificate);
    dst.chain.clone_from(&src.chain);
    dst.date.clone_from(&src.date);
    dst.signing_time = src.signing_time;
    dst.reason.clone_from(&src.reason);
    dst.location.clone_from(&src.location);
    dst.contact.clone_from(&src.contact);
    dst.sub_filter.clone_from(&src.sub_filter);
    dst.doc_timestamp = src.doc_timestamp;
    dst.certify = src.certify;
    dst.digest = src.digest;
    dst.algorithm.clone_from(&src.algorithm);
    dst.timestamp = src.timestamp;
    dst.timestamp_time = src.timestamp_time;
    dst.status = src.status;
    dst.modification.clone_from(&src.modification);
    dst.verdict_shown = src.verdict_shown;
    dst.details.clone_from(&src.details);
}

/// Cryptographically verified signature material before chain, trust, and change checks.
struct VerifiedSignature<'a> {
    covered: usize,
    signed_v: &'a Dict,
    matched_field_ref: Option<ObjRef>,
    certificate: Certificate,
    embedded: &'a [Certificate],
    cms_time: Option<Time>,
    unverified_time: Option<Time>,
    refused: bool,
}

/// Most signature fields whose locks are compared for a signature that is not listed under any of
/// the fields ending its signed revision; past it the locks are left undecided. Each costs a walk of
/// the form, and a real revision ends with one signature.
const MAX_UNBOUND_CANDIDATES: usize = 4;

/// Validate one signature dictionary.
pub fn validate(doc: &Document, bytes: &[u8], trust: &TrustStore, field: &str) -> Option<SignatureInfo> {
    list(doc, bytes, trust).into_iter().find(|s| s.field == field)
}

pub(super) fn unhex(s: &[u8]) -> Option<Vec<u8>> {
    let digits: Vec<u8> = s.iter().copied().filter(|c| !c.is_ascii_whitespace()).collect();
    let val = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    digits.chunks(2).map(|p| Some(val(p[0])? << 4 | p.get(1).map_or(Some(0), |c| val(*c))?)).collect()
}

/// A document timestamp dictionary: `/SubFilter /ETSI.RFC3161`, typed `/DocTimeStamp`
/// (ISO 32000-2 §12.8.5) or, as older writers have it, `/Sig`.
pub(super) fn is_doc_timestamp(d: &Dict) -> bool {
    d.name(b"SubFilter") == Some(b"ETSI.RFC3161") && matches!(d.name(b"Type"), Some(b"DocTimeStamp" | b"Sig"))
}

/// The DocMDP permission level (`/P`, 1 to 3) that signature value `v` asks for in its `/Reference`,
/// or `None` when it asks for none.
pub(super) fn docmdp_reference(doc: &Document, v: &Dict) -> Option<u8> {
    v.get(b"Reference")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|r| doc.resolve(&r).as_dict().cloned())
        .find(|r| r.name(b"TransformMethod") == Some(b"DocMDP"))
        .map(|r| r.get(b"TransformParams").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().and_then(|p| p.int(b"P"))).unwrap_or(2).clamp(1, 3) as u8)
}

/// Whether the catalog's `/Perms /DocMDP` in `doc` is the signature dictionary `v`.
fn names_certification(doc: &Document, v: &Dict) -> bool {
    let Some(root) = doc.root() else { return false };
    let catalog = doc.get(root);
    let Some(perms) = catalog.as_dict().and_then(|c| c.get(b"Perms")).map(|p| doc.resolve(p)) else { return false };
    let Some(named) = perms.as_dict().and_then(|p| p.get(b"DocMDP")).map(|d| doc.resolve(d)) else { return false };
    named.as_dict() == Some(v)
}

/// Set `info.certify` from `doc`, the revision signature value `v` covers. A document has at most
/// one certification, the signature its catalog's `/Perms /DocMDP` names (ISO 32000-2, 12.8.2.2),
/// so a DocMDP reference in any other signature dictionary does not choose the permissions later
/// changes are judged by. Such a signature is checked as an approval signature, with a note.
fn set_certification(doc: &Document, v: &Dict, info: &mut SignatureInfo) {
    let asked = docmdp_reference(doc, v);
    info.certify = asked.filter(|_| names_certification(doc, v));
    let note = Detail::plain(
        "This signature carries certification permissions, but the document does not name it as its certification, so it is checked as an approval signature.",
    );
    info.details.retain(|d| *d != note);
    if asked.is_some() && info.certify.is_none() {
        info.details.push(note);
    }
}

/// Whether `covered` spans the entire file (ignoring trailing whitespace and NUL padding).
fn whole_file(bytes: &[u8], covered: usize) -> bool {
    covered == bytes.len() || bytes.get(covered..).is_some_and(|rest| rest.iter().all(|b| b.is_ascii_whitespace() || *b == 0))
}

/// The raw bytes of `d`'s `/Contents` string.
fn dict_contents(doc: &Document, d: &Dict) -> Option<Vec<u8>> {
    let contents = d.get(b"Contents").map(|c| doc.resolve(c))?;
    let s = contents.as_string()?;
    if s.hex { Some(s.bytes.clone()) } else { unhex(&s.bytes) }
}

/// Locate the signature or standalone timestamp dictionary in an earlier revision `rev`, along
/// with its owning field reference and indirect `/V` reference when present.
fn find_sig_in_revision(rev: &Document, fields: &[Field], field: Option<&Field>, stamp_ref: Option<ObjRef>) -> Option<MatchedSig> {
    if let Some(f) = field {
        // A later field that reuses the name is a different field. Match the object when we
        // have one, and the name only when neither side has an object. Two candidates is not
        // a match: the signature must not be reported on an attacker-chosen widget.
        let mut matched = fields.iter().filter(|of| match f.r {
            Some(want) => of.r == Some(want),
            None => of.r.is_none() && of.name == f.name,
        });
        let found = matched.next()?;
        if matched.next().is_some() {
            return None;
        }
        let v_ref = found.dict.get(b"V").and_then(Object::as_ref);
        Some(MatchedSig { field_ref: found.r, v_ref, dict: found.signature(rev)? })
    } else if let Some(r) = stamp_ref {
        Some(MatchedSig {
            field_ref: None,
            v_ref: Some(r),
            dict: rev.try_get(r.num).ok().and_then(|o| o.as_dict().cloned()).filter(is_doc_timestamp)?,
        })
    } else {
        None
    }
}

/// The revision in which this signature or timestamp first appeared (when an earlier revision
/// already holds it), or the current document, together with its matched field and `/V` refs.
fn earliest_signed_dict(context: &mut SignatureValidation<'_>, v: &Dict) -> (Document, Option<ObjRef>, Option<ObjRef>, Dict) {
    let ends = context.doc.revision_ends();
    if ends.len() > 1 {
        for &end in &ends[..ends.len() - 1] {
            if end < context.bytes.len() && !whole_file(context.bytes, end) {
                let found = if let Some(vc) = context.value_cache.as_deref_mut() {
                    vc.match_in_revision(context.doc, context.bytes, context.cache, context.field, context.stamp_ref, end)
                } else {
                    load_revision_fields(context.doc, context.bytes, context.cache, &mut context.value_cache, context.field, end)
                        .and_then(|rev| rev.find_sig(context.field, context.stamp_ref).map(|m| (rev.doc.clone(), m)))
                };
                if let Some((rev_doc, matched)) = found {
                    return (rev_doc, matched.field_ref, matched.v_ref, matched.dict);
                }
            }
        }
    }
    (context.doc.clone(), context.field.and_then(|f| f.r), context.value_ref, v.clone())
}

/// Validate a signature field's dictionary `v` and record the verdict in `context.info`.
pub(super) fn validate_into(mut context: SignatureValidation<'_>, v: &Dict) {
    let (mut sig_doc, mut matched_field_ref, mut matched_v_ref, mut sig_v) = earliest_signed_dict(&mut context, v);
    // A document timestamp can also be the value of a signature field (Documenso writes
    // `Timestamp_1` that way). Its `/Contents` is a bare RFC 3161 token, not a signature over the
    // document, so it must not be read as one.
    if is_doc_timestamp(&sig_v) || is_doc_timestamp(v) {
        context.info.sub_filter = Some("ETSI.RFC3161".to_string());
        context.info.doc_timestamp = true;
        context.info.timestamp = true;
        validate_doc_timestamp(context, v);
        return;
    }
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, value_ref, mut value_cache } = context;
    let fill_metadata = |d_doc: &Document, d_v: &Dict, info: &mut SignatureInfo| {
        info.date = text(d_doc, d_v, b"M");
        info.reason = text(d_doc, d_v, b"Reason");
        info.location = text(d_doc, d_v, b"Location");
        info.contact = text(d_doc, d_v, b"ContactInfo");
        info.sub_filter = d_v.name(b"SubFilter").map(|s| String::from_utf8_lossy(s).into_owned());
        info.signer = text(d_doc, d_v, b"Name");
        set_certification(d_doc, d_v, info);
    };
    fill_metadata(&sig_doc, &sig_v, info);
    let invalid = |info: &mut SignatureInfo, why: Detail| {
        info.status = Status::Invalid;
        info.details.push(why);
    };
    // Byte ranges: [0 a b c] with the gap holding exactly the hex /Contents.
    let Some(br) = nums(&sig_doc, &sig_v, b"ByteRange").filter(|b| b.len() == 4 && b.iter().all(|x| *x >= 0.0)) else {
        return invalid(info, Detail::plain("The signature has no valid byte range."));
    };
    let [o0, l0, o1, l1] = [br[0] as usize, br[1] as usize, br[2] as usize, br[3] as usize];
    if o0 != 0 || o1 < l0 || o1.checked_add(l1).is_none_or(|end| end > bytes.len()) || o1 - l0 < 2 {
        return invalid(info, Detail::plain("The signature's byte range does not match the file."));
    };
    let gap = &bytes[l0..o1];
    if gap.first() != Some(&b'<') || gap.last() != Some(&b'>') {
        return invalid(info, Detail::plain("The signature's byte range does not exclude exactly its contents."));
    }
    let Some(contents) = unhex(&gap[1..gap.len() - 1]) else { return invalid(info, Detail::plain("The signature contents are not hexadecimal.")) };
    let covered = o1 + l1;
    let mut rev_fields = None;
    if !whole_file(bytes, covered) {
        let Some(rev) = load_revision_fields(doc, bytes, cache, &mut value_cache, field, covered) else {
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        };
        let Some(matched) = rev.find_sig(field, stamp_ref) else {
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        };
        if nums(&rev.doc, &matched.dict, b"ByteRange") != Some(br) {
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        }
        fill_metadata(&rev.doc, &matched.dict, info);
        sig_doc = rev.doc.clone();
        sig_v = matched.dict;
        matched_field_ref = matched.field_ref;
        matched_v_ref = matched.v_ref;
        rev_fields = Some(rev);
    }
    let expected_contents =
        sig_doc.bytes().get(l0..o1).filter(|g| g.first() == Some(&b'<') && g.last() == Some(&b'>')).and_then(|g| unhex(&g[1..g.len() - 1]));
    if dict_contents(&sig_doc, &sig_v) != expected_contents {
        return invalid(info, Detail::plain("The signature's byte range does not exclude exactly its contents."));
    }
    info.signed_len = covered;
    // The signed revision's number: its cross-reference sections (1 for a reconstructed file).
    info.revision = match &rev_fields {
        Some(r) => r.doc.revisions().len().max(1),
        None => cache.revision(doc, bytes, covered).map_or(1, |d| d.revisions().len().max(1)),
    };
    // Key by the matched signature dictionary's indirect ref in the signed revision, not only the
    // current `/V`: two fields repointed to the same `/V` later can still match different dicts.
    let cache_key = matched_v_ref.map(|r| (r, covered));
    if let (Some(key), Some(vc)) = (cache_key, value_cache.as_deref())
        && let Some(cached) = vc.values.get(&key)
    {
        match cached {
            ValueCheck::Early(src) => copy_value_fields(info, src),
            ValueCheck::Finished(finished) => {
                copy_value_fields(info, &finished.base);
                apply_locks_and_verdict(doc, bytes, rev_fields.as_deref(), covered, matched_field_ref, finished, info);
            }
        }
        return;
    }
    // What can't be checked is unknown, not invalid: only data that is wrong or fails its check
    // is "invalid".
    let unsupported = |info: &mut SignatureInfo, why: &str| {
        info.status = Status::Unknown;
        // What is not supported yet is named by the reader, in its own words.
        info.details.push(Detail::of("PdfCraft can't check this signature yet: {}.", Fill::Reason(why.to_owned())));
    };
    if info.sub_filter.as_deref() == Some("adbe.x509.rsa_sha1") {
        let recorded = validate_x509_rsa_sha1(
            SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, value_ref, value_cache: None },
            &sig_doc,
            &sig_v,
            matched_field_ref,
            rev_fields.as_deref(),
            (l0, o1, covered),
            &contents,
        );
        if let (Some(key), Some(vc)) = (cache_key, value_cache) {
            vc.values.insert(key, recorded);
        }
        return;
    }
    let cache_early = |vc: &mut Option<&mut ValidationCache>, info: &SignatureInfo| {
        if let (Some(key), Some(vc)) = (cache_key, vc.as_deref_mut()) {
            vc.values.insert(key, ValueCheck::Early(Box::new(info.clone())));
        }
    };
    let sd = match SignedData::parse(&contents) {
        Ok(sd) => sd,
        Err(SignError::Unsupported(e)) => {
            unsupported(info, &e);
            cache_early(&mut value_cache, info);
            return;
        }
        // What the reader made of it goes in as it stands: it is a developer's detail, not a sentence.
        Err(e) => {
            invalid(info, Detail::of("The signature could not be read ({}).", Fill::Reason(e.to_string())));
            cache_early(&mut value_cache, info);
            return;
        }
    };
    let s = &sd.signer;
    // A quirk is a whole sentence the reader words for itself, so it goes on the list in `WORDINGS`.
    info.details.extend(sd.quirks.iter().copied().map(Detail::plain));
    // The /SubFilter names how the signature binds the document (ISO 32000-2 §12.8.3.3). One that
    // names a detached signature rules out encapsulated content: a detached signature digests the
    // byte ranges itself. Only adbe.pkcs7.sha1 signs their SHA-1 digest, carried as encapsulated
    // content; going by the content alone would let a signature marked detached be bound by SHA-1
    // alone (#9108). The rule runs one way: an adbe.pkcs7.sha1 signature without encapsulated
    // content is read by its CMS's shape, as detached, and so is one with no /SubFilter or one not
    // known here; the binding is reported either way.
    //
    // A signature refused for this is invalid whatever else holds, but the rest is still checked
    // and said (signer, algorithm, timestamp, later changes), so the user sees more than the
    // refusal. Every way out below that is not already invalid makes it so.
    let detached = matches!(info.sub_filter.as_deref(), Some("adbe.pkcs7.detached" | "ETSI.CAdES.detached"));
    let refused = detached && sd.content.is_some();
    if refused {
        invalid(
            info,
            Detail::plain(
                "The signature's /SubFilter says it is detached, but it carries signed content of its own, which a detached signature must not.",
            ),
        );
    }
    // The hash that binds the document: SHA-1 when the signature signs the document's SHA-1 digest.
    let binding = if sd.content.is_some() { DigestAlg::Sha1 } else { s.digest };
    info.digest = Some(binding);
    info.timestamp = s.timestamp;
    let mut unverified_time = None;
    if let Some(raw) = &s.timestamp_token {
        match crate::timestamp::parse_token(raw) {
            Ok(t) => {
                let imprint = t.digest.digest(&[&s.signature]);
                if imprint != t.imprint {
                    info.details.push(Detail::plain("The signature's timestamp token does not cover the signature value."));
                } else {
                    // Only a token from a trusted authority (valid when it stamped) is trusted
                    // time; otherwise its time is reported but validation uses the signer's
                    // own claimed time, as without a timestamp.
                    let mut pool = crate::timestamp::token_certs(raw);
                    pool.extend(trust.certs.iter().cloned());
                    let tsa = t.signer_certificate();
                    let trusted_tsa = tsa
                        .as_ref()
                        .is_some_and(|c| c.valid_at(t.gen_time) && build_chain(c, &pool, Some(t.gen_time)).iter().any(|x| trust.trusts(x)));
                    if !trusted_tsa {
                        unverified_time = Some(t.gen_time);
                    } else if tsa.as_ref().is_some_and(Certificate::may_timestamp) {
                        info.timestamp_time = Some(t.gen_time);
                    } else {
                        info.details.push(Detail::plain("The timestamp authority's certificate is not issued for time stamping."));
                    }
                }
            }
            Err(e) => info.details.push(Detail::of("The signature's timestamp token could not be verified ({}).", Fill::Reason(e.to_string()))),
        }
    }
    // The digest the signature commits to.
    let content_digest = match &sd.content {
        // adbe.pkcs7.sha1: the document's SHA-1 digest is the signed content.
        Some(c) => {
            if *c != cache.digest(DigestAlg::Sha1, bytes, l0, o1, covered) {
                invalid(info, Detail::plain("The document has been altered or corrupted since the signature was applied."));
                cache_early(&mut value_cache, info);
                return;
            }
            s.digest.digest(&[c])
        }
        None => cache.digest(s.digest, bytes, l0, o1, covered),
    };
    // With signed attributes the signature is made over them, not over the document: their
    // message digest is what ties it to the signed bytes, and their content type says what those
    // bytes are (data, for a document). RFC 5652 §5.3 requires both.
    if s.signed_attrs.is_some() {
        match s.content_type.as_deref() {
            Some(crate::cms::DATA) => {}
            Some(_) => {
                invalid(
                    info,
                    Detail::plain("The signature's signed attributes name a content type other than data, so it is not a signature of the document."),
                );
                cache_early(&mut value_cache, info);
                return;
            }
            None => {
                info.details.push(Detail::plain("The signature's signed attributes have no content type, which CMS requires; it was read anyway."))
            }
        }
        if s.message_digest.is_none() {
            invalid(info, Detail::plain("The signature's signed attributes have no message digest, so the signature does not cover the document."));
            cache_early(&mut value_cache, info);
            return;
        }
    }
    // A PDF signature signs data: the document, or (adbe.pkcs7.sha1) its digest. A content-type
    // attribute was checked above, and `SignedData::parse` refuses one that differs from
    // `eContentType`; without that attribute, `eContentType` is the only place that says so.
    if sd.econtent_type != crate::cms::DATA {
        let why = SignError::Malformed("CMS: the encapsulated content is not data".into());
        invalid(info, Detail::of("The signature could not be read ({}).", Fill::Reason(why.to_string())));
        cache_early(&mut value_cache, info);
        return;
    }
    if let Some(md) = &s.message_digest
        && *md != content_digest
    {
        invalid(info, Detail::plain("The document has been altered or corrupted since the signature was applied."));
        cache_early(&mut value_cache, info);
        return;
    }
    let Some(cert) = sd.signer_certificate().cloned() else {
        invalid(info, Detail::plain("The signer's certificate is not in the signature."));
        cache_early(&mut value_cache, info);
        return;
    };
    let signed_with = s.scheme_digest.unwrap_or(s.digest);
    info.algorithm = Some(match sd.content {
        Some(_) => format!("{} with {}, over the document's {} digest", cert.public_key.describe(), signed_with.name(), binding.name()),
        None => format!("{} with {}", cert.public_key.describe(), signed_with.name()),
    });
    info.signer = Some(cert.display_name());
    let mut notes = Vec::new();
    match sd.verify_signature_noting(&cert, &content_digest, &mut notes) {
        // A note is a whole sentence the reader words for itself, like a quirk.
        Ok(true) => {
            info.details.extend(notes.iter().copied().map(Detail::plain));
            // The document's own hash is weak even when the signature over its digest is not.
            if sd.content.is_some() {
                info.details.push(Detail::plain(
                    "The signature signs the document's SHA-1 digest (the legacy adbe.pkcs7.sha1 format), so only SHA-1 binds it to the document.",
                ));
                if let Some(weak) = binding.weakness()
                    && !notes.contains(&weak)
                {
                    info.details.push(Detail::plain(weak));
                }
            }
        }
        Ok(false) => {
            info.certificate = Some(cert);
            invalid(info, Detail::plain("The signature value does not match the signer's certificate: the signature is corrupt."));
            cache_early(&mut value_cache, info);
            return;
        }
        Err(SignError::Unsupported(e)) => {
            info.certificate = Some(cert);
            unsupported(info, &e);
            if refused {
                info.status = Status::Invalid;
            }
            cache_early(&mut value_cache, info);
            return;
        }
        Err(e) => {
            info.certificate = Some(cert);
            invalid(info, Detail::of("The signature could not be checked ({}).", Fill::Reason(e.to_string())));
            cache_early(&mut value_cache, info);
            return;
        }
    }
    let recorded = finish_validation(
        SignatureValidation { doc, bytes, trust, field, stamp_ref, info: &mut *info, cache, value_ref, value_cache: None },
        rev_fields.as_deref(),
        VerifiedSignature {
            covered,
            signed_v: &sig_v,
            matched_field_ref,
            certificate: cert,
            embedded: &sd.certificates,
            cms_time: s.signing_time,
            unverified_time,
            refused,
        },
    );
    if let (Some(key), Some(vc)) = (cache_key, value_cache) {
        vc.values.insert(key, recorded);
    }
}

/// The verdict once the signature value has been checked: chain and trust, the signing time
/// against the certificate's validity, and what later revisions changed.
fn finish_validation(context: SignatureValidation<'_>, rev_fields: Option<&RevisionFields>, verified: VerifiedSignature<'_>) -> ValueCheck {
    let SignatureValidation { doc, bytes, trust, info, .. } = context;
    let VerifiedSignature { covered, signed_v, matched_field_ref, certificate: cert, embedded, cms_time, unverified_time, refused: sig_refused } =
        verified;
    info.signing_time = cms_time.or_else(|| info.date.as_deref().and_then(crate::der::time_from_pdf));
    // The time the chain is judged at: trusted timestamp, else the signer's claimed time.
    let at = info.timestamp_time.or(info.signing_time);
    let (chain, refused) = build_chain_noted(&cert, embedded.iter().chain(trust.anchors()), at);
    let chain: Vec<Certificate> = chain.into_iter().cloned().collect();
    // The first trusted certificate going up the chain, and what makes it trusted.
    let anchor = chain.iter().find_map(|c| trust.source_of(c).map(|s| (c.display_name(), s)));
    let trusted = anchor.is_some();
    info.chain = chain;
    info.certificate = Some(cert.clone());
    if let Some(why) = refused
        && !trusted
    {
        info.details.push(why);
    }
    // Revocation evidence embedded in the document security store, if any. A verified
    // revocation is final: later blocks must not soften the verdict.
    let signer = info.chain.first().cloned();
    let revocation = check_dss_revocation(doc, signer.as_ref(), &at, info);
    // Base changes after signing (independent of which field holds `/V`).
    let base_modification = if whole_file(bytes, covered) {
        Modification::None
    } else {
        // The permissions are the signed revision's: a later one can rewrite `/P` (#1788) or the
        // catalog's `/Perms`. A revision that holds no signature ending at `covered` does not say
        // which permissions apply, so what came after it is judged as when the revision cannot be
        // read: not permitted. When it does, certification comes from this signature's own
        // matched dictionary `signed_v`, never from another field that happens to end there.
        let has_ending = rev_fields.is_some_and(|rev| !rev.ending_indices(covered).is_empty());
        match rev_fields {
            Some(rev) if has_ending => {
                set_certification(&rev.doc, signed_v, info);
                classify_changes(doc, Some(rev.doc.clone()), info.certify)
            }
            _ => classify_changes(doc, None, info.certify),
        }
    };
    let finished =
        Box::new(FinishedValue { base: info.clone(), base_modification, revocation, trusted, anchor, unverified_time, refused: sig_refused });
    apply_locks_and_verdict(doc, bytes, rev_fields, covered, matched_field_ref, &finished, info);
    ValueCheck::Finished(finished)
}

/// The unique field whose signature ends `rev` at `covered` and that matches `matched_field_ref`, or
/// matches `field_name` only when neither side has an object reference, with its signature value.
/// Ambiguous matches return `None`. Only matching fields have their value read: this runs for every
/// field sharing one value.
fn bound_field<'a>(rev: &'a RevisionFields, covered: usize, matched_field_ref: Option<ObjRef>, field_name: &str) -> Option<(&'a Field, Dict)> {
    let idx = rev.find_index(matched_field_ref, field_name)?;
    rev.ending(&rev.fields[idx], covered)
}

/// Apply per-field lock checks and assemble the final modification, status, and detail sentences.
fn apply_locks_and_verdict(
    doc: &Document,
    bytes: &[u8],
    rev_fields: Option<&RevisionFields>,
    covered: usize,
    matched_field_ref: Option<ObjRef>,
    finished: &FinishedValue,
    info: &mut SignatureInfo,
) {
    let revoked = finished.revocation == DssRevocation::Revoked;
    let mut locks = Locked::Kept;
    info.modification = if whole_file(bytes, covered) {
        Modification::None
    } else {
        // The signature's own field, matched by the owning field's object reference when available,
        // and by name only for direct fields without a reference; else every field of the signed
        // revision whose signature ends it.
        let own = rev_fields.and_then(|rev| bound_field(rev, covered, matched_field_ref, &info.field));
        let bound = own.is_some();
        let candidates: Vec<_> = match own {
            Some(own) => vec![own],
            None => rev_fields
                .into_iter()
                .flat_map(|rev| rev.ending_indices(covered).iter().filter_map(|&i| rev.ending(&rev.fields[i], covered)))
                .collect(),
        };
        match (rev_fields, candidates.first()) {
            (Some(rev), Some((field, v))) => {
                // The fields this signature locks, as the signed revision has them, against the
                // document now (#6757). Its locks are its own field's: when that field is not
                // among those ending the revision, any of them could be it, so a lock on any of
                // them leaves the check undecided rather than borrowing another field's. Each
                // candidate costs a walk of the form, so past a few the check is undecided too.
                locks = match bound {
                    true => locked_fields(doc, &rev.doc, field, v),
                    false if candidates.len() > MAX_UNBOUND_CANDIDATES => Locked::Unchecked,
                    false if candidates.iter().any(|(f, v)| locked_fields(doc, &rev.doc, f, v) != Locked::Kept) => Locked::Unchecked,
                    false => Locked::Kept,
                };
                match finished.base_modification.clone() {
                    Modification::Allowed(_) if locks == Locked::Changed => Modification::Disallowed(vec![kind::LOCKED_FIELD]),
                    Modification::Disallowed(mut kinds) if locks == Locked::Changed => {
                        kinds.push(kind::LOCKED_FIELD);
                        Modification::Disallowed(kinds)
                    }
                    m => m,
                }
            }
            _ => finished.base_modification.clone(),
        }
    };
    let mut problems = false;
    // The changes are handed over as the words they are, not stitched into the sentence, so an
    // interface can say both in its own language.
    match &info.modification {
        Modification::None => info.details.push(Detail::plain("This document has not been modified since this signature was applied.")),
        Modification::Allowed(kinds) => info.details.push(Detail::of(
            "The document has been modified since this signature was applied, but the changes are permitted ({}).",
            Fill::Changes(kinds.clone()),
        )),
        Modification::Disallowed(kinds) => {
            let said = Detail::of(
                "The document has been altered since this signature was applied in ways it does not permit ({}).",
                Fill::Changes(kinds.clone()),
            );
            info.status = Status::Invalid;
            info.details.push(said);
            problems = true;
        }
    }
    // A lock that could not be read or compared proves nothing either way: the changes may touch
    // a field it locks, so the signature is not Valid.
    if locks == Locked::Unchecked && !problems {
        info.details.push(Detail::of(
            "The signature could not be checked ({}).",
            Fill::Reason("the fields this signature locks could not all be compared with the signed version".into()),
        ));
        if !revoked {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    if finished.revocation == DssRevocation::Incomplete {
        if !problems {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    if let Some(t) = info.timestamp_time.or(info.signing_time)
        && info.certificate.as_ref().is_some_and(|cert| !cert.valid_at(t))
    {
        info.details.push(Detail::plain("The signer's certificate was not valid at the time of signing."));
        // A verified revocation already made the signature invalid; keep it that way.
        if !problems && !revoked {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    // A `/M` that is there but unreadable, with no other time to go by, leaves the signer's
    // certificate unchecked against any time (expiry, revocation, issuers): not Valid.
    if info.timestamp_time.is_none() && info.signing_time.is_none() && info.date.is_some() {
        info.details.push(Detail::plain("The signing time could not be read, so the signer's certificate could not be checked against it."));
        if !problems && !revoked {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    if let Some(why) = info.certificate.as_ref().and_then(Certificate::signing_problem) {
        info.details.push(why);
        if !problems && !revoked {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    if !finished.trusted {
        info.details.push(Detail::plain(
            "The signer's identity is unknown because it has not been included in your list of trusted certificates and none of its parent certificates are trusted certificates.",
        ));
        if !problems && !revoked {
            info.status = Status::Unknown;
        }
    } else {
        info.details.push(Detail::plain("The signer's identity is valid."));
        // Which list vouched, when one did: the user's own list is the plain case and says nothing.
        if let Some((root, TrustSource::List(list))) = &finished.anchor {
            info.details.push(Detail::of("Its certificate chains to {} in the trust list “{}”.", Fill::Names(root.clone(), list.clone())));
        }
        if !problems && !revoked {
            info.status = Status::Valid;
        }
    }
    if info.timestamp {
        info.details.push(Detail::plain("The signature includes an embedded timestamp."));
    } else {
        info.details.push(Detail::plain("Signing time is from the clock on the signer's computer."));
    }
    if let Some(t) = info.timestamp_time {
        info.details
            .push(Detail::of("The embedded timestamp token is valid and its authority is trusted; trusted time is {}.", Fill::Value(t.to_string())));
    } else if let Some(t) = finished.unverified_time {
        info.details.push(Detail::of(
            "The signature carries an unverified timestamp ({}): the timestamp authority is not in your list of trusted certificates, so the signing time claimed by the signer is used instead.",
            Fill::Value(t.to_string()),
        ));
    }
    if finished.refused {
        info.status = Status::Invalid;
    }
}

/// Distinct evidence streams read from one `/DSS` array.
pub(crate) const MAX_DSS_ENTRIES: usize = 1024;
/// Decoded bytes read from one `/DSS` array; real CRLs and OCSP responses are kilobytes each.
pub(crate) const MAX_DSS_BYTES: usize = 64 << 20;

/// The decoded streams of the `/DSS` evidence array `key` (`/CRLs`, `/OCSPs`), one at a time so
/// each is checked before the next decodes: each stream once and within the evidence size cap,
/// at most [`MAX_DSS_ENTRIES`] distinct ones and [`MAX_DSS_BYTES`] together. A stream past a cap
/// sets [`DssEvidence::cut`] and ends the iteration.
pub(crate) struct DssEvidence<'a> {
    doc: &'a Document,
    items: std::vec::IntoIter<Object>,
    /// Object numbers read: `Document::get` resolves a reference by number, so `5 0 R` and `5 1 R`
    /// are one stream.
    seen: HashSet<u32>,
    /// Full references already tried, resolved or not.
    tried: HashSet<ObjRef>,
    taken: usize,
    left: usize,
    /// A cap stopped the array being read in full.
    pub(crate) cut: bool,
    /// A stream was passed over because it could not be decoded within the evidence size cap.
    /// Not a cap on the array, so it leaves `cut` alone, but the evidence is not all read.
    pub(crate) skipped: bool,
}

impl<'a> DssEvidence<'a> {
    pub(crate) fn new(doc: &'a Document, dss: &Dict, key: &[u8]) -> Self {
        let items = dss.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
        DssEvidence {
            doc,
            items: items.into_iter(),
            seen: HashSet::new(),
            tried: HashSet::new(),
            taken: 0,
            left: MAX_DSS_BYTES,
            cut: false,
            skipped: false,
        }
    }
}

impl Iterator for DssEvidence<'_> {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        if self.cut {
            return None;
        }
        // Repeats are skipped before the caps count anything, so repeating one stream cannot use
        // them up; the scan of the array itself is bounded by the parser's cap on array length.
        for item in self.items.by_ref() {
            // Resolved first: a reference to a generation the slot doesn't hold reads as null and
            // must not make a later, valid reference to the same object number a repeat.
            // A repeat is skipped before anything is resolved: a long chain of repeats costs no
            // lookups. The number is recorded only once the reference gave a stream.
            // Each full reference is tried once, so one that never reaches a stream (a cycle) costs
            // its lookups once, however often it is listed; `seen` keeps object numbers apart so a
            // dead generation can't hide a live one.
            if item.as_ref().is_some_and(|r| self.seen.contains(&r.num) || !self.tried.insert(r)) {
                continue;
            }
            let o = self.doc.resolve(&item);
            let Object::Stream(s) = o.as_ref() else { continue };
            if let Some(r) = item.as_ref() {
                self.seen.insert(r.num);
            }
            if self.taken >= MAX_DSS_ENTRIES {
                self.cut = true;
                return None;
            }
            self.taken += 1;
            // A stream past the evidence cap would not parse as evidence either.
            let Ok(bytes) = s.decoded_within(crate::revocation::MAX_EVIDENCE) else {
                self.skipped = true;
                continue;
            };
            let Some(left) = self.left.checked_sub(bytes.len()) else {
                self.cut = true;
                return None;
            };
            self.left = left;
            return Some(bytes);
        }
        None
    }
}

/// What the catalog's `/DSS` says about the signer's certificate.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DssRevocation {
    /// Verified evidence revokes it.
    Revoked,
    /// A cap stopped the evidence being read in full, and what was read does not revoke it.
    Incomplete,
    /// All of the evidence was read, and none of it revokes it.
    NotRevoked,
}

/// Check the revocation evidence in the catalog's `/DSS` against the signer's chain at `at`.
/// Only evidence whose signature verifies against the issuer counts; returns whether the
/// certificate is revoked (which invalidates the signature), or whether a cap kept the check from
/// reading all of the evidence.
fn check_dss_revocation(doc: &Document, signer: Option<&Certificate>, at: &Option<Time>, info: &mut SignatureInfo) -> DssRevocation {
    use crate::revocation::{CertificateList, OcspResponse, ResponderCrls, RevocationStatus};
    let (Some(signer), Some(at)) = (signer, *at) else { return DssRevocation::NotRevoked };
    let Some(root) = doc.root() else { return DssRevocation::NotRevoked };
    let Some(dss) = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").cloned()).map(|d| doc.resolve(&d)).and_then(|d| d.as_dict().cloned()) else {
        return DssRevocation::NotRevoked;
    };
    let issuer = info.chain.get(1).unwrap_or(signer);
    // A verified revocation wins; "good" from any covering evidence is reported, but never
    // contradicts a revocation.
    let mut revoked = None;
    let mut covered = false;
    let mut sources = Vec::new();
    // The revoked serials of the issuer's CRLs, so that a delegated OCSP responder can be checked
    // against them; each list is dropped before the next one is decoded.
    let mut responder_crls = ResponderCrls::none();
    let mut crls = DssEvidence::new(doc, &dss, b"CRLs");
    for r in crls.by_ref() {
        let Ok(list) = CertificateList::parse(&r) else { continue };
        sources.push("CRL");
        match list.check(signer, issuer, at) {
            RevocationStatus::Revoked { at } => {
                revoked = Some(at);
                break;
            }
            RevocationStatus::Good => covered = true,
            RevocationStatus::Unknown => {}
        }
        responder_crls.add(&list, issuer);
    }
    let mut cut = crls.cut;
    if revoked.is_none() {
        // A cap on the CRLs, or a CRL too large to read, leaves a delegate unproven.
        if crls.cut || crls.skipped {
            responder_crls.mark_incomplete();
        }
        let mut ocsps = DssEvidence::new(doc, &dss, b"OCSPs");
        for r in ocsps.by_ref() {
            let Ok(resp) = OcspResponse::parse(&r) else { continue };
            sources.push("OCSP");
            match resp.check_with_crls(signer, issuer, at, &responder_crls) {
                RevocationStatus::Revoked { at } => {
                    revoked = Some(at);
                    break;
                }
                RevocationStatus::Good => covered = true,
                RevocationStatus::Unknown => {}
            }
        }
        cut |= ocsps.cut;
    }
    match revoked {
        Some(at) => {
            info.status = Status::Invalid;
            // The evidence and the date go in together: one hole, so a reader can put the
            // sentence's parts in whatever order its language wants.
            info.details.push(Detail::of("The signer's certificate has been revoked ({}).", Fill::Value(format!("{}, {at}", sources.join(", ")))));
            DssRevocation::Revoked
        }
        // Evidence past a cap may revoke the certificate, so a partial check proves nothing.
        None if cut => {
            info.details.push(Detail::of(
                "The signature could not be checked ({}).",
                Fill::Reason("the /DSS holds more revocation evidence than PdfCraft reads".into()),
            ));
            DssRevocation::Incomplete
        }
        None if covered => {
            info.details
                .push(Detail::plain("The document's embedded revocation information shows that the signer's certificate has not been revoked."));
            DssRevocation::NotRevoked
        }
        None => DssRevocation::NotRevoked,
    }
}

/// Validate a standalone or field document timestamp dictionary (`/ETSI.RFC3161`): the token must
/// be cryptographically valid and its message imprint must cover the file's signed bytes.
pub(super) fn validate_doc_timestamp(mut context: SignatureValidation<'_>, v: &Dict) {
    let (mut sig_doc, _, mut matched_v_ref, mut sig_v) = earliest_signed_dict(&mut context, v);
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, mut value_cache, .. } = context;
    info.date = text(&sig_doc, &sig_v, b"M");
    let invalid = |info: &mut SignatureInfo, why: Detail| {
        info.status = Status::Invalid;
        info.details.push(why);
    };
    let Some(br) = nums(&sig_doc, &sig_v, b"ByteRange").filter(|b| b.len() == 4 && b.iter().all(|x| *x >= 0.0)) else {
        return invalid(info, Detail::plain("The timestamp has no valid byte range."));
    };
    let [o0, l0, o1, l1] = [br[0] as usize, br[1] as usize, br[2] as usize, br[3] as usize];
    if o0 != 0 || o1 < l0 || o1.checked_add(l1).is_none_or(|end| end > bytes.len()) || o1 - l0 < 2 {
        return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
    }
    let gap = &bytes[l0..o1];
    if gap.first() != Some(&b'<') || gap.last() != Some(&b'>') {
        return invalid(info, Detail::plain("The timestamp's byte range does not exclude exactly its contents."));
    }
    let Some(contents) = unhex(&gap[1..gap.len() - 1]) else {
        return invalid(info, Detail::plain("The timestamp contents are not hexadecimal."));
    };
    let covered = o1 + l1;
    let mut matched_rev = None;
    if !whole_file(bytes, covered) {
        let found = if let Some(vc) = value_cache.as_deref_mut() {
            vc.match_in_revision(doc, bytes, cache, field, stamp_ref, covered)
        } else {
            load_revision_fields(doc, bytes, cache, &mut value_cache, field, covered)
                .and_then(|rev| rev.find_sig(field, stamp_ref).map(|m| (rev.doc.clone(), m)))
        };
        let Some((rev_doc, matched)) = found else {
            return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
        };
        if nums(&rev_doc, &matched.dict, b"ByteRange") != Some(br) {
            return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
        }
        info.date = text(&rev_doc, &matched.dict, b"M");
        sig_doc = rev_doc.clone();
        sig_v = matched.dict;
        matched_v_ref = matched.v_ref;
        matched_rev = Some(rev_doc);
    }
    let expected_contents =
        sig_doc.bytes().get(l0..o1).filter(|g| g.first() == Some(&b'<') && g.last() == Some(&b'>')).and_then(|g| unhex(&g[1..g.len() - 1]));
    if dict_contents(&sig_doc, &sig_v) != expected_contents {
        return invalid(info, Detail::plain("The timestamp's byte range does not exclude exactly its contents."));
    }
    info.signed_len = covered;
    info.revision = match &matched_rev {
        Some(r) => r.revisions().len().max(1),
        None => cache.revision(doc, bytes, covered).map_or(1, |d| d.revisions().len().max(1)),
    };
    let cache_key = matched_v_ref.map(|r| (r, covered));
    if let (Some(key), Some(vc)) = (cache_key, value_cache.as_deref())
        && let Some(ValueCheck::Early(src)) = vc.values.get(&key)
    {
        copy_value_fields(info, src);
        return;
    }
    let cache_early = |vc: &mut Option<&mut ValidationCache>, info: &SignatureInfo| {
        if let (Some(key), Some(vc)) = (cache_key, vc.as_deref_mut()) {
            vc.values.insert(key, ValueCheck::Early(Box::new(info.clone())));
        }
    };
    let token = match crate::timestamp::parse_token(&contents) {
        Ok(t) => t,
        Err(e) => {
            invalid(info, Detail::of("The timestamp token could not be read ({}).", Fill::Reason(e.to_string())));
            cache_early(&mut value_cache, info);
            return;
        }
    };
    info.digest = Some(token.digest);
    info.timestamp_time = Some(token.gen_time);
    info.algorithm = Some(format!("RFC 3161 timestamp ({})", token.digest.name()));
    let doc_digest = token.digest.digest(&[&bytes[..l0], &bytes[o1..covered]]);
    if doc_digest != token.imprint {
        invalid(info, Detail::plain("The document has been altered or corrupted since the timestamp was applied."));
        cache_early(&mut value_cache, info);
        return;
    }
    if let Some(cert) = token.signer_certificate() {
        info.signer = Some(cert.display_name());
        info.certificate = Some(cert.clone());
        if !cert.valid_at(token.gen_time) {
            info.status = Status::Unknown;
            info.details.push(Detail::plain("The timestamp authority's certificate was not valid at the time of timestamping."));
        }
        if !cert.may_timestamp() {
            info.status = Status::Unknown;
            info.details.push(Detail::plain("The timestamp authority's certificate is not issued for time stamping."));
        }
    }
    info.modification = if whole_file(bytes, covered) {
        Modification::None
    } else {
        classify_changes(doc, matched_rev.or_else(|| cache.revision(doc, bytes, covered)), None)
    };
    match &info.modification {
        Modification::None => info.details.push(Detail::plain("This document has not been modified since this timestamp was applied.")),
        Modification::Allowed(kinds) => info.details.push(Detail::of(
            "The document has been modified since this timestamp was applied, but the changes are permitted ({}).",
            Fill::Changes(kinds.clone()),
        )),
        Modification::Disallowed(kinds) => {
            info.status = Status::Invalid;
            info.details.push(Detail::of(
                "The document has been altered since this timestamp was applied in ways it does not permit ({}).",
                Fill::Changes(kinds.clone()),
            ));
        }
    }
    if info.status != Status::Invalid {
        // An untrusted TSA is not proof of anything: the verdict stays Unknown, like an
        // ordinary signature from an unknown signer.
        let mut pool = crate::timestamp::token_certs(&contents);
        pool.extend(trust.certs.iter().cloned());
        // A trusted authority whose certificate was not valid at the time it stamped proves
        // nothing either (its detail is already recorded above): never upgrade that to Valid.
        // Nor does one whose certificate is not issued for time stamping.
        let may_stamp = token.signer_certificate().is_some_and(|c| c.valid_at(token.gen_time) && c.may_timestamp());
        let trusted_tsa = token.signer_certificate().is_some_and(|c| build_chain(&c, &pool, Some(token.gen_time)).iter().any(|x| trust.trusts(x)));
        if trusted_tsa && may_stamp {
            info.status = Status::Valid;
            info.details.push(Detail::plain("The timestamp token is valid and its authority is trusted."));
        } else if trusted_tsa {
            info.status = Status::Unknown;
        } else {
            info.status = Status::Unknown;
            info.details
                .push(Detail::plain("The timestamp token is valid, but the timestamp authority is not in your list of trusted certificates."));
        }
    }
    cache_early(&mut value_cache, info);
}

/// The DER `/Contents` of every signature dictionary in the file (field signatures and
/// document timestamps), for `/VRI` keys and evidence selection.
pub(crate) fn signature_contents(doc: &Document) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen: HashSet<ObjRef> = HashSet::new();
    let mut add = |d: &Dict, r: Option<ObjRef>| {
        if let Some(r) = r
            && !seen.insert(r)
        {
            return;
        }
        let contents = d.get(b"Contents").map(|c| doc.resolve(c));
        let Some(s) = contents.as_deref().and_then(Object::as_string) else { return };
        // Hex strings decode to the DER when parsed; a literal string carries hex text.
        let der = if s.hex { Some(s.bytes.clone()) } else { unhex(&s.bytes) };
        if let Some(der) = der {
            out.push(der);
        }
    };
    for f in sig_fields(doc) {
        if let Some(v) = f.dict.get(b"V") {
            let d = doc.resolve(v);
            if let Some(dd) = d.as_dict() {
                add(dd, v.as_ref());
            }
        }
    }
    for (r, o) in doc.scan_objects() {
        let Some(d) = o.as_dict() else { continue };
        if is_doc_timestamp(d) {
            add(d, Some(r));
        }
    }
    out
}

/// `adbe.x509.rsa_sha1` (ISO 32000-2 §12.8.3.2, deprecated): `/Contents` is the PKCS #1
/// signature as a DER OCTET STRING over the SHA-1 digest of the byte ranges, and `/Cert` holds the
/// signer's certificate (then any others) as DER byte strings.
fn validate_x509_rsa_sha1(
    context: SignatureValidation<'_>,
    sig_doc: &Document,
    v: &Dict,
    matched_field_ref: Option<ObjRef>,
    rev_fields: Option<&RevisionFields>,
    (l0, o1, covered): (usize, usize, usize),
    contents: &[u8],
) -> ValueCheck {
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, value_ref, .. } = context;
    let fail = |info: &mut SignatureInfo, why: Detail| {
        info.status = Status::Invalid;
        info.details.push(why);
    };
    let certs: Vec<Certificate> = match v.get(b"Cert").map(|c| sig_doc.resolve(c)).as_deref() {
        Some(Object::Array(a)) => a.iter().filter_map(|c| sig_doc.resolve(c).as_string().map(|s| s.bytes.clone())).collect::<Vec<_>>(),
        Some(Object::String(s)) => vec![s.bytes.clone()],
        _ => Vec::new(),
    }
    .iter()
    .filter_map(|raw| Certificate::parse(raw).ok())
    .collect();
    let Some(cert) = certs.first().cloned() else {
        fail(info, Detail::plain("The signer's certificate is not in the signature."));
        return ValueCheck::Early(Box::new(info.clone()));
    };
    let signature = match crate::der::Tlv::parse_ber(contents).and_then(|(t, _)| t.octets("signature").map(|o| o.into_owned())) {
        Ok(sig) => sig,
        // What the reader made of it goes in as it stands: it is a developer's detail, not a sentence.
        Err(e) => {
            fail(info, Detail::of("The signature could not be read ({}).", Fill::Reason(e.to_string())));
            return ValueCheck::Early(Box::new(info.clone()));
        }
    };
    info.digest = Some(DigestAlg::Sha1);
    info.algorithm = Some(format!("{} with SHA-1", cert.public_key.describe()));
    info.signer = Some(cert.display_name());
    let digest = cache.digest(DigestAlg::Sha1, bytes, l0, o1, covered);
    let mut notes = Vec::new();
    match cert.public_key.verify_noting(crate::keys::Scheme::RsaPkcs1, DigestAlg::Sha1, &digest, &signature, &mut notes) {
        // A note is a whole sentence the reader words for itself, so it goes on the list in `WORDINGS`.
        Ok(true) => info.details.extend(notes.into_iter().map(Detail::plain)),
        Ok(false) => {
            info.certificate = Some(cert);
            fail(info, Detail::plain("The document has been altered or corrupted since the signature was applied."));
            return ValueCheck::Early(Box::new(info.clone()));
        }
        // Only what PdfCraft doesn't support yet is "can't check"; a key or value that is
        // malformed is a signature that doesn't verify (as on the CMS path).
        Err(SignError::Unsupported(e)) => {
            info.certificate = Some(cert);
            info.status = Status::Unknown;
            // What is not supported yet is named by the reader, in its own words.
            info.details.push(Detail::of("PdfCraft can't check this signature yet: {}.", Fill::Reason(e.to_string())));
            return ValueCheck::Early(Box::new(info.clone()));
        }
        Err(e) => {
            info.certificate = Some(cert);
            fail(info, Detail::of("The signature could not be verified ({}).", Fill::Reason(e.to_string())));
            return ValueCheck::Early(Box::new(info.clone()));
        }
    }
    info.details.push(Detail::plain("The signature uses the legacy adbe.x509.rsa_sha1 format."));
    info.details.extend(DigestAlg::Sha1.weakness().map(Detail::plain));
    finish_validation(
        SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, value_ref, value_cache: None },
        rev_fields,
        VerifiedSignature {
            covered,
            signed_v: v,
            matched_field_ref,
            certificate: cert,
            embedded: &certs,
            cms_time: None,
            unverified_time: None,
            refused: false,
        },
    )
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    /// A listing keeps a bounded number of opened revisions, each a copy of the file up to its end, however many the
    /// file has; the ones past it still open.
    #[test]
    fn a_listing_keeps_a_bounded_number_of_revisions() {
        let mut doc = Document::new_empty();
        for i in 0..12 {
            let root = doc.root().unwrap();
            doc.update_dict(root, |d| d.set(b"Unknown".to_vec(), Object::Int(i))).unwrap();
            let bytes = if i == 0 {
                pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default())
            } else {
                pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default())
            };
            doc = Document::open(std::sync::Arc::new(bytes.unwrap())).unwrap();
        }
        let ends = doc.revision_ends();
        assert!(ends.len() > MAX_KEPT_REVISIONS);
        let (digests, mut kept) = (DigestCache::default(), ValidationCache::default());
        for &end in &ends {
            assert!(kept.revision_fields(&doc, doc.bytes(), &digests, end).is_some(), "the revision ending at {end} opens");
        }
        assert!(kept.revisions.len() <= MAX_KEPT_REVISIONS, "{} kept", kept.revisions.len());
        assert_eq!(kept.revision_summaries.len(), ends.len(), "every revision keeps its compact field summary");
    }

    #[test]
    fn shared_doc_timestamp_value_is_cached() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        raw.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n");
        let ts_prefix = b"3 0 obj\n<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /Contents <";
        let ts_hex = b"00";
        let l0 = raw.len() + ts_prefix.len() - 1;
        let o1 = l0 + 1 + ts_hex.len() + 1;
        raw.extend_from_slice(ts_prefix);
        raw.extend_from_slice(ts_hex);
        raw.extend_from_slice(b"> /ByteRange [0 ");
        raw.extend_from_slice(l0.to_string().as_bytes());
        raw.extend_from_slice(b" ");
        raw.extend_from_slice(o1.to_string().as_bytes());
        raw.extend_from_slice(b" 0] >>\nendobj\n");
        let covered = raw.len();
        // Patch l1 to cover the rest of the file.
        let br_str = format!("/ByteRange [0 {l0} {o1} {}]", covered - o1);
        let old_br = format!("/ByteRange [0 {l0} {o1} 0]");
        let padded = format!("{br_str:<width$}", width = old_br.len());
        let final_bytes = if padded.len() == old_br.len() {
            String::from_utf8_lossy(&raw).replace(&old_br, &padded).into_bytes()
        } else {
            let l1 = covered - o1;
            let mut r = Vec::new();
            r.extend_from_slice(b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
            r.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n");
            let p = b"3 0 obj\n<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /Contents <";
            let l0b = r.len() + p.len() - 1;
            let o1b = l0b + 1 + ts_hex.len() + 1;
            r.extend_from_slice(p);
            r.extend_from_slice(ts_hex);
            r.extend_from_slice(b"> /ByteRange [0 ");
            r.extend_from_slice(l0b.to_string().as_bytes());
            r.extend_from_slice(b" ");
            r.extend_from_slice(o1b.to_string().as_bytes());
            r.extend_from_slice(b" ");
            let tail = format!("{l1:04}] >>\nendobj\n");
            r.extend_from_slice(tail.as_bytes());
            let _ = l1;
            r
        };
        let bytes = std::sync::Arc::new(final_bytes);
        let doc = Document::open(bytes.clone()).unwrap();
        let ts_ref = ObjRef::new(3, 0);
        let ts = doc.get(ts_ref).as_dict().cloned().unwrap();
        let br = nums(&doc, &ts, b"ByteRange").unwrap();
        let covered = (br[2] + br[3]) as usize;
        let trust = TrustStore::default();
        let digests = DigestCache::default();
        let mut kept = ValidationCache::default();

        let make_info = || SignatureInfo {
            field: "ts".into(),
            signed: true,
            read_only: false,
            page: None,
            rect: None,
            visible: false,
            signer: None,
            certificate: None,
            chain: Vec::new(),
            date: None,
            signing_time: None,
            reason: None,
            location: None,
            contact: None,
            sub_filter: Some("ETSI.RFC3161".into()),
            doc_timestamp: true,
            certify: None,
            revision: 0,
            signed_len: 0,
            digest: None,
            algorithm: None,
            timestamp: true,
            timestamp_time: None,
            status: Status::Unknown,
            modification: Modification::None,
            verdict_shown: false,
            details: Vec::new(),
        };

        let mut first = make_info();
        validate_doc_timestamp(
            SignatureValidation {
                doc: &doc,
                bytes: &bytes,
                trust: &trust,
                field: None,
                stamp_ref: Some(ts_ref),
                info: &mut first,
                cache: &digests,
                value_ref: Some(ts_ref),
                value_cache: Some(&mut kept),
            },
            &ts,
        );
        assert_eq!(first.status, Status::Invalid);
        assert!(kept.values.contains_key(&(ts_ref, covered)), "timestamp outcome is cached by (v_ref, covered)");

        // Replace cached entry with a sentinel to prove the second call hits the cache.
        let mut sentinel = make_info();
        sentinel.status = Status::Valid;
        sentinel.signer = Some("cached".into());
        kept.values.insert((ts_ref, covered), ValueCheck::Early(Box::new(sentinel)));

        let mut second = make_info();
        validate_doc_timestamp(
            SignatureValidation {
                doc: &doc,
                bytes: &bytes,
                trust: &trust,
                field: None,
                stamp_ref: Some(ts_ref),
                info: &mut second,
                cache: &digests,
                value_ref: Some(ts_ref),
                value_cache: Some(&mut kept),
            },
            &ts,
        );
        assert_eq!(second.status, Status::Valid);
        assert_eq!(second.signer.as_deref(), Some("cached"));
    }
}
