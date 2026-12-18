use super::changes::same_object;
use super::listing::{DigestCache, Field, list, nums, sig_fields, text};
use super::locks::{LockScope, Locked, lock_scope};
use super::operations::judge_changes;
use super::types::{Detail, Fill, Modification, Status, TrustSource, TrustStore, kind};
use super::{
    Certificate, Dict, DigestAlg, Document, HashMap, HashSet, ObjRef, Object, SignError, SignatureInfo, SignedData, Time, build_chain,
    build_chain_noted,
};
use std::collections::hash_map::Entry;
use std::rc::Rc;

/// Inputs and output target for validating one signature or document timestamp. `field` is the
/// field the signature is read from now, `stamp_ref` a document timestamp's own object. A
/// signature is its signer's only in the field that held that same dictionary in the revision its
/// byte range covers (#5175, #7032): a field added or renamed later, that names the signer's
/// dictionary or holds a copy of it, has bytes that check out but was never signed.
pub(super) struct SignatureValidation<'a> {
    pub(super) doc: &'a Document,
    pub(super) bytes: &'a [u8],
    pub(super) trust: &'a TrustStore,
    pub(super) field: Option<&'a Field>,
    pub(super) stamp_ref: Option<ObjRef>,
    pub(super) info: &'a mut SignatureInfo,
    pub(super) cache: &'a DigestCache,
}

/// Cryptographically verified signature material before chain, trust, and change checks.
struct VerifiedSignature<'a> {
    covered: usize,
    certificate: Certificate,
    embedded: &'a [Certificate],
    cms_time: Option<Time>,
    unverified_time: Option<Time>,
}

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

/// The field among `fields` (an earlier revision's signature fields) that is `f`. A later field
/// that reuses the name is a different field. Match the object when we have one, and the name
/// only when neither side has an object. Two candidates is not a match: the signature must not be
/// reported on an attacker-chosen widget. This is the one rule for which field a signature
/// belongs to.
fn same_field(fields: Vec<Field>, f: &Field) -> Option<Field> {
    let mut matched = fields.into_iter().filter(|of| match f.r {
        Some(want) => of.r == Some(want),
        None => of.r.is_none() && of.name == f.name,
    });
    let found = matched.next()?;
    if matched.next().is_some() {
        return None;
    }
    Some(found)
}

/// Locate the signature or standalone timestamp dictionary in an earlier revision `rev`.
fn find_sig_in_revision(rev: &Document, field: Option<&Field>, stamp_ref: Option<ObjRef>) -> Option<Dict> {
    if let Some(f) = field {
        same_field(sig_fields(rev), f)?.signature(rev)
    } else if let Some(r) = stamp_ref {
        rev.try_get(r.num).ok().and_then(|o| o.as_dict().cloned()).filter(is_doc_timestamp)
    } else {
        None
    }
}

/// The ends of the revisions before the last that [`earliest_signed_dict`] looks in, oldest first.
fn earlier_ends(doc: &Document, bytes: &[u8]) -> Vec<usize> {
    let ends = doc.revision_ends();
    let before_last = &ends[..ends.len().saturating_sub(1)];
    before_last.iter().copied().filter(|&end| end < bytes.len() && !whole_file(bytes, end)).collect()
}

/// The revision in which this signature or timestamp first appeared (when an earlier revision
/// already holds it), or the current document.
fn earliest_signed_dict(context: &SignatureValidation<'_>, v: &Dict) -> (Document, Dict) {
    for end in earlier_ends(context.doc, context.bytes) {
        if let Some(old) = context.cache.revision(context.doc, context.bytes, end)
            && let Some(old_v) = find_sig_in_revision(&old, context.field, context.stamp_ref)
        {
            return (old, old_v);
        }
    }
    (context.doc.clone(), v.clone())
}

/// What validating a field reads of it, beyond the value it names, so that fields reading the same
/// may share one verdict. Validation reads a field only in the revisions it looks in: the earlier
/// ones [`earliest_signed_dict`] looks in, and the one the signature's byte range covers. There it
/// reads the signature the field held ([`find_sig_in_revision`]) and, in the covered one, whether
/// that is this signature under the same name ([`held_in`]) and the field's `/Lock`
/// ([`lock_scope`]). Fields that held no signature in any of them read alike; so do fields that
/// held one value by reference under their own names, with the same `/Lock` reference or none.
/// Any other field is judged on its own: whether it held this signature when signed decides its
/// verdict (#5175, #7041). Each revision's fields are read once, when first asked about, so many
/// fields naming one value, held or not, are judged once between them (#6041).
pub(super) struct HeldBefore<'a> {
    doc: &'a Document,
    bytes: &'a [u8],
    cache: &'a DigestCache,
    earlier: Option<Vec<usize>>,
    /// By revision end: what each field there holds, by [`same_field`]'s identity (the object, or
    /// the name of a field with none). Two fields of one identity hold `None` together, as
    /// [`same_field`] matches neither.
    signed: HashMap<usize, HashMap<FieldIdentity, Option<Rc<Signed>>>>,
}

/// A field as [`same_field`] tells fields apart: its object, or the name of a field with none.
type FieldIdentity = (Option<ObjRef>, Option<String>);

/// A signature a field of an earlier revision held, as far as validating it reads it.
struct Signed {
    name: String,
    /// The value's object; `None` when it is written in place.
    value: Option<ObjRef>,
    /// The field's `/Lock`: `Ok(None)` without one, `Err` when it is not a reference.
    lock: Result<Option<ObjRef>, ()>,
    /// Where the value's byte range ends.
    covered: Option<usize>,
}

/// What a field's verdict on a value depends on, by [`HeldBefore::share`]: equal keys, equal
/// verdicts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SharedVerdict {
    value: ObjRef,
    /// In each earlier revision, then in the covered one (with its end): the signature the field
    /// held there, or none.
    earlier: Vec<Option<HeldValue>>,
    covered: Option<(usize, Option<HeldValue>)>,
}

/// A held signature as a field's verdict reads it: the value's object, the field's `/Lock`
/// reference, and whether the field had the name it has now.
type HeldValue = (ObjRef, Option<ObjRef>, bool);

/// Where the byte range of the signature dictionary `v` ends, when that is a revision before the
/// whole file.
fn covered_end(doc: &Document, bytes: &[u8], v: &Dict) -> Option<usize> {
    nums(doc, v, b"ByteRange")
        .filter(|b| b.len() == 4 && b.iter().all(|x| *x >= 0.0))
        .and_then(|b| (b[2] as usize).checked_add(b[3] as usize))
        .filter(|&end| end <= bytes.len() && !whole_file(bytes, end))
}

impl<'a> HeldBefore<'a> {
    pub(super) fn new(doc: &'a Document, bytes: &'a [u8], cache: &'a DigestCache) -> Self {
        Self { doc, bytes, cache, earlier: None, signed: HashMap::new() }
    }

    fn identity(f: &Field) -> FieldIdentity {
        match f.r {
            Some(r) => (Some(r), None),
            None => (None, Some(f.name.clone())),
        }
    }

    /// The signature the field of identity `id` held in the revision ending at `end`.
    fn held_at(&mut self, end: usize, id: &FieldIdentity) -> Option<Rc<Signed>> {
        let (doc, bytes, cache) = (self.doc, self.bytes, self.cache);
        let fields = self.signed.entry(end).or_insert_with(|| {
            let Some(old) = cache.revision(doc, bytes, end) else { return HashMap::new() };
            let mut fields = HashMap::new();
            for of in sig_fields(&old) {
                let signed = of.signature(&old).map(|sig| {
                    let lock = match of.dict.get(b"Lock") {
                        None => Ok(None),
                        Some(Object::Ref(r)) => Ok(Some(*r)),
                        Some(_) => Err(()),
                    };
                    let value = of.dict.get(b"V").and_then(Object::as_ref);
                    let covered = covered_end(&old, bytes, &sig);
                    Rc::new(Signed { name: of.name.clone(), value, lock, covered })
                });
                match fields.entry(Self::identity(&of)) {
                    Entry::Occupied(mut o) => {
                        o.insert(None);
                    }
                    Entry::Vacant(v) => {
                        v.insert(signed);
                    }
                }
            }
            fields
        });
        fields.get(id).cloned().flatten()
    }

    /// The key under which field `f`, whose value is the signature dictionary `v` held at
    /// `value`, shares its verdict with other fields; `None` when it is judged on its own (it held
    /// a value written in place, or a `/Lock` that is not a reference).
    pub(super) fn share(&mut self, f: &Field, value: ObjRef, v: &Dict) -> Option<SharedVerdict> {
        let (doc, bytes) = (self.doc, self.bytes);
        let id = Self::identity(f);
        let as_held = |s: &Signed| -> Result<HeldValue, ()> { Ok((s.value.ok_or(())?, s.lock?, s.name == f.name)) };
        let ends = self.earlier.get_or_insert_with(|| earlier_ends(doc, bytes)).clone();
        let mut earlier = Vec::with_capacity(ends.len());
        // The signature validation reads first: its byte range says which revision it covers.
        let mut first: Option<Rc<Signed>> = None;
        for end in ends {
            let held = self.held_at(end, &id);
            if first.is_none() {
                first.clone_from(&held);
            }
            earlier.push(held.map(|s| as_held(&s)).transpose().ok()?);
        }
        let covered = match &first {
            Some(s) => s.covered,
            None => covered_end(doc, bytes, v),
        };
        let covered = match covered {
            Some(end) => Some((end, self.held_at(end, &id).map(|s| as_held(&s)).transpose().ok()?)),
            None => None,
        };
        Some(SharedVerdict { value, earlier, covered })
    }
}

/// Validate a signature field's dictionary `v` and record the verdict in `context.info`.
pub(super) fn validate_into(context: SignatureValidation<'_>, v: &Dict) {
    let (mut sig_doc, mut sig_v) = earliest_signed_dict(&context, v);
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
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache } = context;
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
    if !whole_file(bytes, covered) {
        let Some(old) = cache.revision(doc, bytes, covered) else {
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        };
        // This field did not hold this signature in the revision its bytes cover: a copy, or one
        // a later field names. Its bytes may check out, but adding it is a change no permitted
        // operation explains (#5175, #7032).
        let Some(old_v) = find_sig_in_revision(&old, field, stamp_ref).filter(|old_v| nums(&old, old_v, b"ByteRange").as_ref() == Some(&br)) else {
            info.modification = Modification::Disallowed(vec![kind::OTHER]);
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        };
        fill_metadata(&old, &old_v, info);
        (sig_doc, sig_v) = (old, old_v);
    }
    let expected_contents =
        sig_doc.bytes().get(l0..o1).filter(|g| g.first() == Some(&b'<') && g.last() == Some(&b'>')).and_then(|g| unhex(&g[1..g.len() - 1]));
    if dict_contents(&sig_doc, &sig_v) != expected_contents {
        return invalid(info, Detail::plain("The signature's byte range does not exclude exactly its contents."));
    }
    info.signed_len = covered;
    // The signed revision's number: its cross-reference sections (1 for a reconstructed file).
    info.revision = cache.revision(doc, bytes, covered).map_or(1, |d| d.revisions().len().max(1));
    // What can't be checked is unknown, not invalid: only data that is wrong or fails its check
    // is "invalid".
    let unsupported = |info: &mut SignatureInfo, why: &str| {
        info.status = Status::Unknown;
        // What is not supported yet is named by the reader, in its own words.
        info.details.push(Detail::of("PdfCraft can't check this signature yet: {}.", Fill::Reason(why.to_owned())));
    };
    if info.sub_filter.as_deref() == Some("adbe.x509.rsa_sha1") {
        return validate_x509_rsa_sha1(
            SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache },
            (&sig_doc, &sig_v),
            v,
            (l0, o1, covered),
            &contents,
        );
    }
    let sd = match SignedData::parse(&contents) {
        Ok(sd) => sd,
        Err(SignError::Unsupported(e)) => return unsupported(info, &e),
        // What the reader made of it goes in as it stands: it is a developer's detail, not a sentence.
        Err(e) => return invalid(info, Detail::of("The signature could not be read ({}).", Fill::Reason(e.to_string()))),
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
                return invalid(info, Detail::plain("The document has been altered or corrupted since the signature was applied."));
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
                return invalid(
                    info,
                    Detail::plain("The signature's signed attributes name a content type other than data, so it is not a signature of the document."),
                );
            }
            None => {
                info.details.push(Detail::plain("The signature's signed attributes have no content type, which CMS requires; it was read anyway."))
            }
        }
        if s.message_digest.is_none() {
            return invalid(
                info,
                Detail::plain("The signature's signed attributes have no message digest, so the signature does not cover the document."),
            );
        }
    }
    // A PDF signature signs data: the document, or (adbe.pkcs7.sha1) its digest. A content-type
    // attribute was checked above, and `SignedData::parse` refuses one that differs from
    // `eContentType`; without that attribute, `eContentType` is the only place that says so.
    if sd.econtent_type != crate::cms::DATA {
        let why = SignError::Malformed("CMS: the encapsulated content is not data".into());
        return invalid(info, Detail::of("The signature could not be read ({}).", Fill::Reason(why.to_string())));
    }
    if let Some(md) = &s.message_digest
        && *md != content_digest
    {
        return invalid(info, Detail::plain("The document has been altered or corrupted since the signature was applied."));
    }
    let Some(cert) = sd.signer_certificate().cloned() else {
        return invalid(info, Detail::plain("The signer's certificate is not in the signature."));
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
            return invalid(info, Detail::plain("The signature value does not match the signer's certificate: the signature is corrupt."));
        }
        Err(SignError::Unsupported(e)) => {
            info.certificate = Some(cert);
            unsupported(info, &e);
            if refused {
                info.status = Status::Invalid;
            }
            return;
        }
        Err(e) => {
            info.certificate = Some(cert);
            return invalid(info, Detail::of("The signature could not be checked ({}).", Fill::Reason(e.to_string())));
        }
    }
    finish_validation(
        SignatureValidation { doc, bytes, trust, field, stamp_ref, info: &mut *info, cache },
        VerifiedSignature { covered, certificate: cert, embedded: &sd.certificates, cms_time: s.signing_time, unverified_time },
        v,
    );
    if refused {
        info.status = Status::Invalid;
    }
}

/// The verdict once the signature value has been checked: chain and trust, the signing time
/// against the certificate's validity, and what later revisions changed. `v` is the signature
/// dictionary as the field holds it now.
fn finish_validation(context: SignatureValidation<'_>, verified: VerifiedSignature<'_>, v: &Dict) {
    let SignatureValidation { doc, bytes, trust, field, info, cache, .. } = context;
    let VerifiedSignature { covered, certificate: cert, embedded, cms_time, unverified_time } = verified;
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
    let revoked = revocation == DssRevocation::Revoked;
    // Changes after signing.
    let mut locks = Locked::Kept;
    info.modification = if whole_file(bytes, covered) {
        Modification::None
    } else {
        // The permissions are the signed revision's: a later one can rewrite `/P` (#1788) or the
        // catalog's `/Perms`. This signature is the one whose byte range ends that revision, in
        // the field it is listed under now. A revision that holds no signature ending it does not
        // say which permissions apply, so what came after it is judged as when the revision
        // cannot be read: not permitted.
        let old = cache.revision(doc, bytes, covered);
        match (old, field) {
            (Some(old), Some(field)) => match held_in(&old, field, v, covered) {
                Held::By(signed_field, signed_value) => {
                    set_certification(&old, &signed_value, info);
                    // The fields this signature locks, as the signed revision has them, against
                    // the document now (#6757).
                    let scope = lock_scope(doc, &old, &signed_field, &signed_value);
                    locks = scope.state;
                    judge_changes(doc, Some(old), info.certify, &scope)
                }
                // Another field ended the signed revision, or this one under another name or
                // value: it shows a signature it did not hold when signed, whatever the bytes
                // check out to.
                Held::Elsewhere => Modification::Disallowed(vec![kind::OTHER]),
                Held::Nowhere => judge_changes(doc, None, info.certify, &LockScope::none()),
            },
            _ => judge_changes(doc, None, info.certify, &LockScope::none()),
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
    if revocation == DssRevocation::Incomplete {
        if !problems {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    if let Some(t) = info.timestamp_time.or(info.signing_time)
        && !cert.valid_at(t)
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
    if let Some(why) = cert.signing_problem() {
        info.details.push(why);
        if !problems && !revoked {
            info.status = Status::Unknown;
        }
        problems = true;
    }
    if !trusted {
        info.details.push(Detail::plain(
            "The signer's identity is unknown because it has not been included in your list of trusted certificates and none of its parent certificates are trusted certificates.",
        ));
        if !problems && !revoked {
            info.status = Status::Unknown;
        }
    } else {
        info.details.push(Detail::plain("The signer's identity is valid."));
        // Which list vouched, when one did: the user's own list is the plain case and says nothing.
        if let Some((root, TrustSource::List(list))) = anchor {
            info.details.push(Detail::of("Its certificate chains to {} in the trust list “{}”.", Fill::Names(root, list)));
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
    } else if let Some(t) = unverified_time {
        info.details.push(Detail::of(
            "The signature carries an unverified timestamp ({}): the timestamp authority is not in your list of trusted certificates, so the signing time claimed by the signer is used instead.",
            Fill::Value(t.to_string()),
        ));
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

/// Which field of the signed revision held the signature that ends it, as [`held_in`] finds it.
enum Held {
    /// This field, with the signature dictionary it held.
    By(Field, Dict),
    /// Signed, but not by this field as it is now: by another field, or by this one under
    /// another name or with another value.
    Elsewhere,
    /// No field holds a signature ending the revision.
    Nowhere,
}

/// Whether the signed revision `old` (the file up to `covered`) held the signature read now from
/// field `now_field`: the same field by [`same_field`], under the same name, whose signature ends
/// that revision and whose value is the same dictionary (`now` is the one read now): the same
/// object, or, written in place, the same contents.
fn held_in(old: &Document, now_field: &Field, now: &Dict, covered: usize) -> Held {
    let ends_it = |v: &Dict| nums(old, v, b"ByteRange").is_some_and(|b| b.len() == 4 && b[2] + b[3] == covered as f64);
    let fields = sig_fields(old);
    if !fields.iter().any(|f| f.signature(old).is_some_and(|v| ends_it(&v))) {
        return Held::Nowhere;
    }
    let Some(was) = same_field(fields, now_field) else { return Held::Elsewhere };
    let Some(signed) = was.signature(old).filter(|v| ends_it(v)) else { return Held::Elsewhere };
    let value = now_field.dict.get(b"V").and_then(Object::as_ref);
    let held = was.dict.get(b"V").and_then(Object::as_ref);
    let same_value = held == value && (value.is_some() || same_object(&Object::Dict(signed.clone()), &Object::Dict(now.clone())));
    if was.name == now_field.name && same_value { Held::By(was, signed) } else { Held::Elsewhere }
}

/// Validate a standalone or field document timestamp dictionary (`/ETSI.RFC3161`): the token must
/// be cryptographically valid and its message imprint must cover the file's signed bytes. The
/// field it is read from must have held it when it was applied, or its own object must have been
/// it then.
pub(super) fn validate_doc_timestamp(context: SignatureValidation<'_>, v: &Dict) {
    let (mut sig_doc, mut sig_v) = earliest_signed_dict(&context, v);
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache } = context;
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
    if !whole_file(bytes, covered) {
        let Some(old) = cache.revision(doc, bytes, covered) else {
            return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
        };
        // Not the timestamp that was applied here: a copy, or one a later field names. A
        // standalone one whose own object the revision can't read says that instead.
        let Some(old_v) = find_sig_in_revision(&old, field, stamp_ref).filter(|old_v| nums(&old, old_v, b"ByteRange").as_ref() == Some(&br)) else {
            let unreadable = field.is_none() && stamp_ref.is_some_and(|r| old.try_get(r.num).is_err());
            info.modification = Modification::Disallowed(vec![if unreadable { kind::UNREADABLE } else { kind::OTHER }]);
            return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
        };
        info.date = text(&old, &old_v, b"M");
        (sig_doc, sig_v) = (old, old_v);
    }
    let expected_contents =
        sig_doc.bytes().get(l0..o1).filter(|g| g.first() == Some(&b'<') && g.last() == Some(&b'>')).and_then(|g| unhex(&g[1..g.len() - 1]));
    if dict_contents(&sig_doc, &sig_v) != expected_contents {
        return invalid(info, Detail::plain("The timestamp's byte range does not exclude exactly its contents."));
    }
    info.signed_len = covered;
    info.revision = cache.revision(doc, bytes, covered).map_or(1, |d| d.revisions().len().max(1));
    let token = match crate::timestamp::parse_token(&contents) {
        Ok(t) => t,
        Err(e) => return invalid(info, Detail::of("The timestamp token could not be read ({}).", Fill::Reason(e.to_string()))),
    };
    info.digest = Some(token.digest);
    info.timestamp_time = Some(token.gen_time);
    info.algorithm = Some(format!("RFC 3161 timestamp ({})", token.digest.name()));
    let doc_digest = token.digest.digest(&[&bytes[..l0], &bytes[o1..covered]]);
    if doc_digest != token.imprint {
        return invalid(info, Detail::plain("The document has been altered or corrupted since the timestamp was applied."));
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
    info.modification = if covered == bytes.len() || bytes[covered..].iter().all(|b| b.is_ascii_whitespace() || *b == 0) {
        Modification::None
    } else {
        let old = cache.revision(doc, bytes, covered);
        let held = old.as_ref().map(|old| match (field, stamp_ref) {
            (Some(f), _) => Ok(matches!(held_in(old, f, v, covered), Held::By(..))),
            // The dictionary itself was in the revision it timestamps, as it was then.
            (None, Some(r)) => old.try_get(r.num).map(|was| old.generation(r.num) == r.generation && same_object(&was, &doc.get(r))),
            (None, None) => Ok(false),
        });
        match held {
            // Its own object, unreadable in the revision it timestamps.
            Some(Err(_)) => Modification::Disallowed(vec![kind::UNREADABLE]),
            // Not the timestamp that was applied: a copy, or one named by a later field.
            Some(Ok(false)) => Modification::Disallowed(vec![kind::OTHER]),
            _ => judge_changes(doc, old, None, &LockScope::none()),
        }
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
/// `(sig_doc, v)` is the signature dictionary as signed, `now` as the field holds it now.
fn validate_x509_rsa_sha1(
    context: SignatureValidation<'_>,
    (sig_doc, v): (&Document, &Dict),
    now: &Dict,
    (l0, o1, covered): (usize, usize, usize),
    contents: &[u8],
) {
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache } = context;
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
    let Some(cert) = certs.first().cloned() else { return fail(info, Detail::plain("The signer's certificate is not in the signature.")) };
    let signature = match crate::der::Tlv::parse_ber(contents).and_then(|(t, _)| t.octets("signature").map(|o| o.into_owned())) {
        Ok(sig) => sig,
        // What the reader made of it goes in as it stands: it is a developer's detail, not a sentence.
        Err(e) => return fail(info, Detail::of("The signature could not be read ({}).", Fill::Reason(e.to_string()))),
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
            return fail(info, Detail::plain("The document has been altered or corrupted since the signature was applied."));
        }
        // Only what PdfCraft doesn't support yet is "can't check"; a key or value that is
        // malformed is a signature that doesn't verify (as on the CMS path).
        Err(SignError::Unsupported(e)) => {
            info.certificate = Some(cert);
            info.status = Status::Unknown;
            // What is not supported yet is named by the reader, in its own words.
            info.details.push(Detail::of("PdfCraft can't check this signature yet: {}.", Fill::Reason(e.to_string())));
            return;
        }
        Err(e) => {
            info.certificate = Some(cert);
            return fail(info, Detail::of("The signature could not be verified ({}).", Fill::Reason(e.to_string())));
        }
    }
    info.details.push(Detail::plain("The signature uses the legacy adbe.x509.rsa_sha1 format."));
    info.details.extend(DigestAlg::Sha1.weakness().map(Detail::plain));
    finish_validation(
        SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache },
        VerifiedSignature { covered, certificate: cert, embedded: &certs, cms_time: None, unverified_time: None },
        now,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A classic-xref PDF of `objs`, numbered from 1, with object 1 as the catalog.
    fn pdf(objs: &[&str]) -> Document {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    fn at(num: u32) -> ObjRef {
        ObjRef { num, generation: 0 }
    }

    /// A signature is its signer's only in the field that held that dictionary in the revision it
    /// signs: the same name, the same field object, the same value (#5175, #7032). Field "A"
    /// (object 4) holds signature 5, which ends the revision at 1000; field "B" (object 6) holds
    /// nothing.
    #[test]
    fn a_signature_is_bound_to_the_field_that_held_it_when_signed() {
        let old = pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 6 0 R] >> >>",
            "<< /Type /Pages /Kids [] /Count 0 >>",
            "<< >>",
            "<< /FT /Sig /T (A) /V 5 0 R >>",
            "<< /Type /Sig /ByteRange [0 10 20 980] /Contents <00> >>",
            "<< /FT /Sig /T (B) >>",
        ]);
        let value = old.get(at(5)).as_dict().cloned().unwrap();
        // The field as it is read now: its name, its object, and its value by reference or in place.
        let held = |name: &str, field: Option<u32>, v: Option<u32>, now: &Dict, covered: usize| {
            let mut dict = Dict::new();
            dict.set(b"FT".to_vec(), Object::name("Sig"));
            dict.set(b"V".to_vec(), v.map_or_else(|| Object::Dict(now.clone()), |v| Object::Ref(at(v))));
            // No `/Ff`, `/Parent` or widgets, so the listing would read this field as writable.
            let now_field = Field { name: name.to_string(), r: field.map(at), dict, ..Default::default() };
            held_in(&old, &now_field, now, covered)
        };
        assert!(matches!(held("A", Some(4), Some(5), &value, 1000), Held::By(f, _) if f.r == Some(at(4))));
        // Read now under another name, from another field object, or from a copy of the value.
        assert!(matches!(held("B", Some(6), Some(5), &value, 1000), Held::Elsewhere));
        assert!(matches!(held("C", Some(4), Some(5), &value, 1000), Held::Elsewhere));
        assert!(matches!(held("A", Some(7), Some(5), &value, 1000), Held::Elsewhere));
        assert!(matches!(held("A", Some(4), Some(8), &value, 1000), Held::Elsewhere));
        // A value read in place now, where the field held one by reference, is another one.
        let mut other = value.clone();
        other.set(b"Reason".to_vec(), Object::String(pdfcraft_cos::PdfString::text("forged")));
        assert!(matches!(held("A", Some(4), None, &other, 1000), Held::Elsewhere));
        // No field ends the revision there.
        assert!(matches!(held("A", Some(4), Some(5), &value, 999), Held::Nowhere));
    }

    /// A classic-xref file written one revision after another, each a list of objects; each later
    /// revision points back with `/Prev`.
    fn file(revisions: &[Vec<(u32, String)>]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let (mut prev, mut size) = (None, 1);
        for rows in revisions {
            let mut table = String::new();
            for (num, body) in rows {
                size = size.max(num + 1);
                table.push_str(&format!("{num} 1\n{:010} 00000 n \n", out.len()));
                out.extend_from_slice(format!("{num} 0 obj\n{body}\nendobj\n").as_bytes());
            }
            let xref = out.len();
            out.extend_from_slice(b"xref\n");
            if prev.is_none() {
                out.extend_from_slice(b"0 1\n0000000000 65535 f \n");
            }
            out.extend_from_slice(table.as_bytes());
            let back = prev.map(|p| format!(" /Prev {p}")).unwrap_or_default();
            out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R{back} >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
            prev = Some(xref);
        }
        out
    }

    /// Fields that held one signature value when it was made, under the names they have now and
    /// with the same lock or none, are validated alike, so the listing judges them once (#6041);
    /// so are fields added since that name it. A field that held it with another lock, one whose
    /// lock is written in place, and one renamed since are each judged on their own (review of
    /// #7041).
    #[test]
    fn fields_that_held_one_value_alike_share_a_verdict() {
        let signed = |end: &str| -> Vec<(u32, String)> {
            [
                (1, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 6 0 R 7 0 R 8 0 R 9 0 R] >> >>".to_string()),
                (2, "<< /Type /Pages /Kids [] /Count 0 >>".into()),
                (3, "<< /Type /SigFieldLock /Action /All >>".into()),
                (4, "<< /FT /Sig /T (A) /V 5 0 R >>".into()),
                (5, format!("<< /Type /Sig /ByteRange [0 10 20 {end}] /Contents <00> >>")),
                (6, "<< /FT /Sig /T (B) /V 5 0 R >>".into()),
                (7, "<< /FT /Sig /T (C) /V 5 0 R /Lock 3 0 R >>".into()),
                (8, "<< /FT /Sig /T (D) /V 5 0 R /Lock << /Type /SigFieldLock /Action /All >> >>".into()),
                (9, "<< /FT /Sig /T (E) /V 5 0 R >>".into()),
            ]
            .into()
        };
        // The signature's byte range ends where its revision does: the same width either way.
        let end = file(&[signed("        ")]).len();
        let first = signed(&format!("{:<8}", end - 20));
        assert_eq!(file(std::slice::from_ref(&first)).len(), end);
        let later = vec![
            (1, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R] >> >>".to_string()),
            (9, "<< /FT /Sig /T (Renamed) /V 5 0 R >>".into()),
            (10, "<< /FT /Sig /T (F) /V 5 0 R >>".into()),
            (11, "<< /FT /Sig /T (G) /V 5 0 R >>".into()),
        ];
        let bytes = file(&[first, later]);
        let doc = Document::open(Arc::new(bytes.clone())).unwrap();
        let cache = DigestCache::default();
        let mut held = HeldBefore::new(&doc, &bytes, &cache);
        let v = doc.get(at(5)).as_dict().cloned().unwrap();
        let fields = sig_fields(&doc);
        let mut key = |name: &str| held.share(fields.iter().find(|f| f.name == name).unwrap(), at(5), &v);
        let [a, b, c, d, renamed, f, g] = ["A", "B", "C", "D", "Renamed", "F", "G"].map(&mut key);
        assert!(a.is_some() && f.is_some());
        assert_eq!(a, b, "two fields that held the value under their own names");
        assert_eq!(f, g, "two fields added since");
        assert_ne!(a, f, "a field that held it and one added since");
        assert_ne!(a, c, "a field that held it with a lock");
        assert_eq!(d, None, "a lock written in place");
        assert!(renamed.is_some() && renamed != a && renamed != f, "a field renamed since");
    }
}
