use super::changes::classify_changes;
use super::listing::{DigestCache, Field, list, nums, sig_fields, text};
use super::locks::{Locked, locked_fields};
use super::types::{Detail, Fill, Modification, Status, TrustSource, TrustStore, kind};
use super::{
    Certificate, Dict, DigestAlg, Document, HashSet, ObjRef, Object, SignError, SignatureInfo, SignedData, Time, build_chain, build_chain_noted,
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
    pub(super) when: &'a Judging,
}

/// The times a signature without a trusted timestamp of its own is judged at.
pub(super) struct Judging {
    /// The current time, from the caller's clock.
    pub(super) now: Time,
    /// The file's trusted document timestamps.
    pub(super) stamps: Vec<Stamp>,
}

/// A trusted document timestamp: every byte before `covers` existed at `at`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Stamp {
    pub(super) covers: usize,
    pub(super) at: Time,
}

/// Cryptographically verified signature material before chain, trust, and change checks.
struct VerifiedSignature<'a> {
    covered: usize,
    certificate: Certificate,
    embedded: &'a [Certificate],
    cms_time: Option<Time>,
    unverified_time: Option<Time>,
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

/// Locate the signature or standalone timestamp dictionary in an earlier revision `rev`.
fn find_sig_in_revision(rev: &Document, field: Option<&Field>, stamp_ref: Option<ObjRef>) -> Option<Dict> {
    if let Some(f) = field {
        // A later field that reuses the name is a different field. Match the object when we
        // have one, and the name only when neither side has an object. Two candidates is not
        // a match: the signature must not be reported on an attacker-chosen widget.
        let mut matched = sig_fields(rev).into_iter().filter(|of| match f.r {
            Some(want) => of.r == Some(want),
            None => of.r.is_none() && of.name == f.name,
        });
        let found = matched.next()?;
        if matched.next().is_some() {
            return None;
        }
        found.signature(rev)
    } else if let Some(r) = stamp_ref {
        rev.try_get(r.num).ok().and_then(|o| o.as_dict().cloned()).filter(is_doc_timestamp)
    } else {
        None
    }
}

/// The revision in which this signature or timestamp first appeared (when an earlier revision
/// already holds it), or the current document.
pub(super) fn earliest_signed_dict(context: &SignatureValidation<'_>, v: &Dict) -> (Document, Dict) {
    let (_, doc, v) = earliest_signed(context, v);
    (doc, v)
}

/// [`earliest_signed_dict`], with where that revision ends (`None`: the current document), so a
/// caller can keep the place and let the document go ([`signed_at`]).
pub(super) fn earliest_signed(context: &SignatureValidation<'_>, v: &Dict) -> (Option<usize>, Document, Dict) {
    let ends = context.doc.revision_ends();
    if ends.len() > 1 {
        for &end in &ends[..ends.len() - 1] {
            if end < context.bytes.len()
                && !whole_file(context.bytes, end)
                && let Some(old) = context.cache.revision(context.doc, context.bytes, end)
                && let Some(old_v) = find_sig_in_revision(&old, context.field, context.stamp_ref)
            {
                return (Some(end), old, old_v);
            }
        }
    }
    (None, context.doc.clone(), v.clone())
}

/// The signature or timestamp `v` as first signed, in the revision ending at `end` that
/// [`earliest_signed`] found, opened again through the cache; or as it is now. When that
/// revision no longer reads, it is looked for again.
pub(super) fn signed_at(context: &SignatureValidation<'_>, v: &Dict, end: Option<usize>) -> (Document, Dict) {
    let Some(end) = end else { return (context.doc.clone(), v.clone()) };
    context
        .cache
        .revision(context.doc, context.bytes, end)
        .and_then(|old| find_sig_in_revision(&old, context.field, context.stamp_ref).map(|old_v| (old, old_v)))
        .unwrap_or_else(|| earliest_signed_dict(context, v))
}

/// Whether field value `v`, first signed as `signed_v` ([`earliest_signed_dict`]), is a document
/// timestamp: as it was signed, or as it is now.
pub(super) fn holds_doc_timestamp(v: &Dict, signed_v: &Dict) -> bool {
    is_doc_timestamp(signed_v) || is_doc_timestamp(v)
}

/// Validate a signature field's dictionary `v`, first signed as `signed` ([`earliest_signed_dict`]),
/// and record the verdict in `context.info`. A document timestamp from a trusted authority gives
/// back the time it proves.
pub(super) fn validate_as_signed(context: SignatureValidation<'_>, v: &Dict, signed: (Document, Dict)) -> Option<Stamp> {
    let (sig_doc, sig_v) = signed;
    // A document timestamp can also be the value of a signature field (Documenso writes
    // `Timestamp_1` that way). Its `/Contents` is a bare RFC 3161 token, not a signature over the
    // document, so it must not be read as one.
    if holds_doc_timestamp(v, &sig_v) {
        context.info.sub_filter = Some("ETSI.RFC3161".to_string());
        context.info.doc_timestamp = true;
        context.info.timestamp = true;
        return validate_doc_timestamp(context, v);
    }
    validate_signature(context, sig_doc, sig_v);
    None
}

/// Validate a signature (not a document timestamp) whose dictionary, as first signed, is `sig_v`
/// in `sig_doc`.
fn validate_signature(context: SignatureValidation<'_>, mut sig_doc: Document, mut sig_v: Dict) {
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, when } = context;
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
        let Some(old_v) = find_sig_in_revision(&old, field, stamp_ref) else {
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        };
        if nums(&old, &old_v, b"ByteRange") != Some(br) {
            return invalid(info, Detail::plain("The signature's byte range does not match the file."));
        }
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
            SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, when },
            &sig_doc,
            &sig_v,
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
                    // time; otherwise its time is reported but validation uses the current
                    // time, as without a timestamp.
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
        SignatureValidation { doc, bytes, trust, field, stamp_ref, info: &mut *info, cache, when },
        VerifiedSignature { covered, certificate: cert, embedded: &sd.certificates, cms_time: s.signing_time, unverified_time },
    );
    if refused {
        info.status = Status::Invalid;
    }
}

/// The verdict once the signature value has been checked: chain and trust, the signing time
/// against the certificate's validity, and what later revisions changed.
fn finish_validation(context: SignatureValidation<'_>, verified: VerifiedSignature<'_>) {
    let SignatureValidation { doc, bytes, trust, info, cache, when, .. } = context;
    let VerifiedSignature { covered, certificate: cert, embedded, cms_time, unverified_time } = verified;
    info.signing_time = cms_time.or_else(|| info.date.as_deref().and_then(crate::der::time_from_pdf));
    // The certificates the chain may be built from: the file's own, and those trusted directly
    // or through a trust list.
    let pool: Vec<Certificate> = embedded.iter().chain(trust.anchors()).cloned().collect();
    // The time the chain and the revocation evidence are judged at: the signature's own trusted
    // timestamp, else the earliest trusted document timestamp that covers the signature (it
    // proves the signature existed then), else now. The signer's claimed time (signingTime, else
    // `/M`) is the signer's own word, so it is shown but never moves the judging time, and without
    // it the checks still run (#7929).
    let stamped = when.stamps.iter().filter(|s| covered <= s.covers).map(|s| s.at).min().filter(|_| info.timestamp_time.is_none());
    let at = info.timestamp_time.or(stamped).unwrap_or(when.now);
    let (chain, refused) = build_chain_noted(&cert, &pool, Some(at));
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
    // Without a trusted timestamp of its own the signature is judged later than the signer's
    // claimed time used to be, often after the evidence's window closed: a revocation the
    // evidence states still counts then.
    let stale_counts = info.timestamp_time.is_none();
    let revocation = check_dss_revocation(doc, signer.as_ref(), &pool, at, stale_counts, info);
    let revoked = revocation == DssRevocation::Revoked;
    // Changes after signing.
    let mut locks = Locked::Kept;
    info.modification = if whole_file(bytes, covered) {
        Modification::None
    } else {
        // The permissions are the signed revision's: a later one can rewrite `/P` (#1788) or the
        // catalog's `/Perms`. This signature is the one whose byte range ends that revision. A
        // revision that holds no such signature does not say which permissions apply, so what
        // came after it is judged as when the revision cannot be read: not permitted.
        let old = cache.revision(doc, bytes, covered);
        // Every field of the signed revision whose signature ends it; the one this signature is
        // listed under, when it is there, is the one it was made in.
        let mut ending: Vec<_> = old
            .as_ref()
            .map(|old| {
                sig_fields(old)
                    .into_iter()
                    .filter_map(|f| {
                        let v = f.signature(old)?;
                        nums(old, &v, b"ByteRange").is_some_and(|b| b.len() == 4 && b[2] + b[3] == covered as f64).then_some((f, v))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let bound = ending.iter().position(|(f, _)| f.name == info.field);
        let candidates = match bound {
            Some(i) => vec![ending.swap_remove(i)],
            None => std::mem::take(&mut ending),
        };
        match (old, candidates.first()) {
            (Some(old), Some((field, v))) => {
                set_certification(&old, v, info);
                // The fields this signature locks, as the signed revision has them, against the
                // document now (#6757). Its locks are its own field's: when that field is not
                // among those ending the revision, any of them could be it, so a lock on any of
                // them leaves the check undecided rather than borrowing another field's. Each
                // candidate costs a walk of the form, so past a few the check is undecided too.
                locks = match bound {
                    Some(_) => locked_fields(doc, &old, field, v),
                    None if candidates.len() > MAX_UNBOUND_CANDIDATES => Locked::Unchecked,
                    None if candidates.iter().any(|(f, v)| locked_fields(doc, &old, f, v) != Locked::Kept) => Locked::Unchecked,
                    None => Locked::Kept,
                };
                match classify_changes(doc, Some(old), info.certify) {
                    Modification::Allowed(_) if locks == Locked::Changed => Modification::Disallowed(vec![kind::LOCKED_FIELD]),
                    Modification::Disallowed(mut kinds) if locks == Locked::Changed => {
                        kinds.push(kind::LOCKED_FIELD);
                        Modification::Disallowed(kinds)
                    }
                    m => m,
                }
            }
            _ => classify_changes(doc, None, info.certify),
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
    if !cert.valid_at(at) {
        info.details.push(match (info.timestamp_time, stamped) {
            (Some(_), _) => Detail::plain("The signer's certificate was not valid at the time of signing."),
            (None, Some(t)) => Detail::of(
                "The signer's certificate was not valid at {}, the time of the earliest trusted document timestamp that covers the signature.",
                Fill::Value(t.to_string()),
            ),
            (None, None) => Detail::plain(
                "The signer's certificate is not valid now, and no timestamp from a trusted authority shows that it was valid when the document was signed.",
            ),
        });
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
    note_judging_time(info, unverified_time, stamped);
}

/// Say where the time `info`'s signature was judged at came from: its own trusted timestamp, the
/// earliest trusted document timestamp that covers it (`stamped`), or now, with an untrusted
/// timestamp (`unverified_time`) passed over.
fn note_judging_time(info: &mut SignatureInfo, unverified_time: Option<Time>, stamped: Option<Time>) {
    if info.timestamp {
        info.details.push(Detail::plain("The signature includes an embedded timestamp."));
    } else {
        info.details.push(Detail::plain("Signing time is from the clock on the signer's computer."));
    }
    if let Some(t) = info.timestamp_time {
        info.details
            .push(Detail::of("The embedded timestamp token is valid and its authority is trusted; trusted time is {}.", Fill::Value(t.to_string())));
    } else if let Some(t) = unverified_time {
        info.details.push(match stamped {
            Some(_) => Detail::of(
                "The signature carries an unverified timestamp ({}): the timestamp authority is not in your list of trusted certificates, so it is not relied on.",
                Fill::Value(t.to_string()),
            ),
            None => Detail::of(
                "The signature carries an unverified timestamp ({}): the timestamp authority is not in your list of trusted certificates, so the certificates are checked at the current time instead.",
                Fill::Value(t.to_string()),
            ),
        });
    }
    if let Some(t) = stamped {
        info.details.push(Detail::of(
            "The certificates are checked at {}, the time of the earliest trusted document timestamp that covers the signature.",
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

/// Now, by the system clock, for a caller that does not give its own clock: when a signature
/// without a trusted timestamp is judged.
pub(super) fn current_time() -> Time {
    let secs = match web_time::SystemTime::now().duration_since(web_time::SystemTime::UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_secs()).map_or(i64::MIN, |s| -s),
    };
    Time::from_unix(secs)
}

/// Check the revocation evidence in the catalog's `/DSS` against the signer's chain at `at`.
/// Only evidence whose signature verifies against the issuer counts; returns whether the
/// certificate is revoked (which invalidates the signature), or whether a cap kept the check from
/// reading all of the evidence.
///
/// The issuer is the chain's, else the certificate in `pool` named as the signer's issuer whose
/// key signed it. The chain leaves out an issuer that is not valid at `at` (one that has expired
/// since, say), but that issuer's evidence still speaks for the signer: it can only revoke it or
/// report it good, never make it trusted.
fn check_dss_revocation(
    doc: &Document,
    signer: Option<&Certificate>,
    pool: &[Certificate],
    at: Time,
    stale_counts: bool,
    info: &mut SignatureInfo,
) -> DssRevocation {
    use crate::revocation::{CertificateList, OcspResponse, ResponderCrls, RevocationStatus};
    let Some(signer) = signer else { return DssRevocation::NotRevoked };
    let Some(root) = doc.root() else { return DssRevocation::NotRevoked };
    let Some(dss) = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").cloned()).map(|d| doc.resolve(&d)).and_then(|d| d.as_dict().cloned()) else {
        return DssRevocation::NotRevoked;
    };
    let issuer =
        info.chain.get(1).or_else(|| pool.iter().find(|c| c.subject.raw == signer.issuer.raw && signer.signed_by(&c.public_key))).unwrap_or(signer);
    // A verified revocation wins; "good" from any covering evidence is reported, but never
    // contradicts a revocation. A revocation only evidence outside its window states counts
    // unless evidence covering `at` and issued after it reports the certificate good: a hold can
    // be lifted, and newer evidence then no longer lists it. Good evidence issued before the
    // revoking evidence says nothing of what that evidence later states (review of #8046).
    //
    // This stale fallback is a stop-gap for #7928: remove it once #8296 lands. #8296 reads a
    // revocation dated before `at` from `check` itself and leaves out certificate holds; this
    // fallback reads evidence at its own issue time, where a hold still revokes, so keeping both
    // would re-admit the holds #8296 excludes.
    let mut revoked = None;
    // The revocation the latest-issued stale evidence states, with that evidence's issue time.
    let mut stale: Option<(Time, Time)> = None;
    // The latest issue time of evidence covering `at` that reports the certificate good.
    let mut covered: Option<Time> = None;
    let mut note_stale = |stated: Option<Time>, issued: Time| {
        if let Some(when) = stated
            && stale.is_none_or(|(_, latest)| issued > latest)
        {
            stale = Some((when, issued));
        }
    };
    let note_good = |issued: Time, covered: &mut Option<Time>| {
        if covered.is_none_or(|latest| issued > latest) {
            *covered = Some(issued);
        }
    };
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
            RevocationStatus::Good => note_good(list.this_update, &mut covered),
            // Outside its window, the list is read as of when it was issued.
            RevocationStatus::Unknown => {
                if stale_counts {
                    note_stale(stated_revocation(list.check(signer, issuer, list.this_update), at), list.this_update);
                }
            }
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
                // Issued as of the signer's own entry: `Good` comes only from it.
                RevocationStatus::Good => {
                    if let Some(entry) = resp.response_for(signer, issuer) {
                        note_good(entry.this_update, &mut covered);
                    }
                }
                // Outside its window, the response is read as of when it was produced for the
                // signer's certificate.
                RevocationStatus::Unknown => {
                    if stale_counts && let Some(issued) = resp.response_for(signer, issuer).map(|r| r.this_update) {
                        note_stale(stated_revocation(resp.check_with_crls(signer, issuer, issued, &responder_crls), at), issued);
                    }
                }
            }
        }
        cut |= ocsps.cut;
    }
    // Evidence past a cap may report the certificate good, so a stale revocation then proves
    // nothing either way.
    let outweighed = |issued: Time| covered.is_some_and(|good| good > issued);
    let revoked = revoked.or(stale.filter(|&(_, issued)| !outweighed(issued) && !cut).map(|(when, _)| when));
    let covered = covered.is_some();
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

/// The date of a revocation that verified evidence `status`, read as of its own issue, states,
/// when that date is not after `at`.
///
/// Evidence states the revocations made before it was issued whatever its window: the window says
/// how long its "not revoked" holds. So a revocation dated by `at` still counts once the window
/// has closed, as when a signature without a trusted timestamp is judged now.
fn stated_revocation(status: crate::revocation::RevocationStatus, at: Time) -> Option<Time> {
    match status {
        crate::revocation::RevocationStatus::Revoked { at: when } if when <= at => Some(when),
        _ => None,
    }
}

/// Validate a standalone or field document timestamp dictionary (`/ETSI.RFC3161`): the token must
/// be cryptographically valid and its message imprint must cover the file's signed bytes. One whose
/// authority is trusted, valid when it stamped and issued for time stamping gives back the time it
/// proves, whatever was changed after it.
pub(super) fn validate_doc_timestamp(context: SignatureValidation<'_>, v: &Dict) -> Option<Stamp> {
    let mut proof = None;
    check_doc_timestamp(context, v, &mut proof);
    proof
}

fn check_doc_timestamp(context: SignatureValidation<'_>, v: &Dict, proof: &mut Option<Stamp>) {
    let (mut sig_doc, mut sig_v) = earliest_signed_dict(&context, v);
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, .. } = context;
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
        let Some(old_v) = find_sig_in_revision(&old, field, stamp_ref) else {
            return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
        };
        if nums(&old, &old_v, b"ByteRange") != Some(br) {
            return invalid(info, Detail::plain("The timestamp's byte range does not match the file."));
        }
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
    // An untrusted TSA is not proof of anything. A trusted authority whose certificate was not
    // valid at the time it stamped proves nothing either, nor does one whose certificate is not
    // issued for time stamping.
    let mut pool = crate::timestamp::token_certs(&contents);
    pool.extend(trust.certs.iter().cloned());
    let may_stamp = token.signer_certificate().is_some_and(|c| c.valid_at(token.gen_time) && c.may_timestamp());
    let trusted_tsa = token.signer_certificate().is_some_and(|c| build_chain(&c, &pool, Some(token.gen_time)).iter().any(|x| trust.trusts(x)));
    if trusted_tsa && may_stamp {
        *proof = Some(Stamp { covers: l0, at: token.gen_time });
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
        classify_changes(doc, cache.revision(doc, bytes, covered), None)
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
        // Untrusted, the verdict stays Unknown, like an ordinary signature from an unknown signer;
        // an authority that may not stamp (its detail is already recorded above) is never Valid.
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
fn validate_x509_rsa_sha1(context: SignatureValidation<'_>, sig_doc: &Document, v: &Dict, (l0, o1, covered): (usize, usize, usize), contents: &[u8]) {
    let SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, when } = context;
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
        SignatureValidation { doc, bytes, trust, field, stamp_ref, info, cache, when },
        VerifiedSignature { covered, certificate: cert, embedded: &certs, cms_time: None, unverified_time: None },
    );
}
