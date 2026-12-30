//! Revocation evidence (RFC 5280 CRLs, RFC 6960 OCSP): parsing, signature verification and
//! status lookup for evidence embedded in a DSS or supplied by the caller. Never fetches:
//! the transport and the choice of evidence stay with the caller.

use std::collections::HashSet;

use crate::der::Tlv;
use crate::der::tag;
use crate::keys::{self, DigestAlg, PublicKey};
use crate::x509::Certificate;
use crate::{SignError, Time};

/// A DER size cap: real CRLs and OCSP responses are far smaller.
pub(crate) const MAX_EVIDENCE: usize = 2 * 1024 * 1024;

#[cfg(test)]
const ID_PKIX_OCSP_BASIC: &str = "1.3.6.1.5.5.7.48.1.1";
const EKU_OCSP_SIGNING: &str = "1.3.6.1.5.5.7.3.9";
/// id-pkix-ocsp-nocheck: the delegated responder's own revocation is not to be checked.
const OCSP_NOCHECK: &str = "1.3.6.1.5.5.7.48.1.5";

/// What a piece of revocation evidence says about a certificate at a point in time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevocationStatus {
    /// The evidence covers the certificate and does not revoke it.
    Good,
    /// The evidence covers the certificate and revokes it.
    Revoked { at: Time },
    /// The evidence does not cover the certificate, is outside its window, or could not be
    /// verified.
    Unknown,
}

#[cfg(test)]
fn bad(what: impl Into<String>) -> SignError {
    SignError::Malformed(format!("revocation: {}", what.into()))
}

fn strip(b: &[u8]) -> &[u8] {
    match b {
        [0, rest @ ..] if !rest.is_empty() => rest,
        v => v,
    }
}

fn valid_in_window(this: Time, next: Option<Time>, at: Time) -> bool {
    at >= this && next.is_none_or(|n| at <= n)
}

/// `producedAt` from a signed OCSP `ResponseData`, after the optional version and the
/// responderID (RFC 6960 §4.2.1).
fn produced_at(tbs: &[u8]) -> Option<Time> {
    let fields = Tlv::parse_all(tbs).ok()?.children().ok()?;
    let mut f = fields.into_iter().skip_while(|t| t.tag == crate::der::tag::ctx(0));
    f.next()?;
    f.next()?.time().ok()
}

/// CRLReason `certificateHold` (RFC 5280 §5.3.1): a suspension that may be lifted.
const REASON_CERTIFICATE_HOLD: u64 = 6;
/// CRLReason `removeFromCRL`: a delta CRL entry that lifts a hold or removes an entry, not a
/// revocation.
const REASON_REMOVE_FROM_CRL: u64 = 8;
const EXT_REASON_CODE: &str = "2.5.29.21";

fn bad_reason() -> SignError {
    SignError::Malformed("revocation: the revoked entry cannot be read back".into())
}

/// Whether a revocation whose reason was read back as `reason` may not be permanent: it is a
/// hold, a removal, or it could not be read.
fn not_permanent(reason: Result<Option<u64>, SignError>) -> bool {
    reason.map_or(true, |r| matches!(r, Some(REASON_CERTIFICATE_HOLD | REASON_REMOVE_FROM_CRL)))
}

/// Whether the CRL entry for `serial` in the signed `tbsCertList` may not be a permanent
/// revocation (see [`not_permanent`]). The shared parser keeps no reason codes, so this walks
/// the signed bytes again.
fn crl_entry_may_be_lifted(tbs: &[u8], serial: &[u8]) -> bool {
    let reason = || -> Result<Option<u64>, SignError> {
        let fields = Tlv::parse_all(tbs)?.children()?;
        // version, signature, issuer, thisUpdate and nextUpdate come first; the list of revoked
        // certificates is the first SEQUENCE after the times.
        let Some(time) = fields.iter().position(|t| t.tag == tag::UTC_TIME || t.tag == tag::GENERALIZED_TIME) else { return Err(bad_reason()) };
        let Some(list) = fields[time + 1..].iter().find(|t| t.tag == tag::SEQUENCE) else { return Err(bad_reason()) };
        for entry in list.children()? {
            let e = entry.children()?;
            if e.first().is_none_or(|s| strip(s.uint_bytes()) != strip(serial)) {
                continue;
            }
            let Some(extensions) = e.get(2) else { return Ok(None) };
            for ext in extensions.children()? {
                let x = ext.children()?;
                if x.first().map(|o| o.oid()).transpose()?.as_deref() == Some(EXT_REASON_CODE) {
                    let value = x.last().ok_or_else(bad_reason)?.octets("reasonCode")?;
                    return Ok(Some(Tlv::parse_all(&value)?.enumerated()?));
                }
            }
            return Ok(None);
        }
        Err(bad_reason())
    };
    not_permanent(reason())
}

const EXT_DELTA_CRL_INDICATOR: &str = "2.5.29.27";
const EXT_ISSUING_DISTRIBUTION_POINT: &str = "2.5.29.28";

/// Whether the signed `tbsCertList` does not list every certificate of its issuer like the one
/// checked (`ca` for a CA certificate, `v3` for a version 3 one): a delta CRL
/// (`deltaCRLIndicator`), or one whose `issuingDistributionPoint` limits it to the other kind of
/// certificate, to attribute certificates or to some reasons, or makes it indirect. Such a list
/// proves nothing by leaving a serial out. One that cannot be read counts as partial.
fn crl_is_partial(tbs: &[u8], ca: bool, v3: bool) -> bool {
    let partial = || -> Result<bool, SignError> {
        let fields = Tlv::parse_all(tbs)?.children()?;
        // crlExtensions are the `[0]` after the revoked certificates.
        let Some(extensions) = fields.iter().find(|t| t.tag == tag::ctx(0)) else { return Ok(false) };
        for ext in extensions.inner()?.children()? {
            let x = ext.children()?;
            match x.first().map(|o| o.oid()).transpose()?.as_deref() {
                Some(EXT_DELTA_CRL_INDICATOR) => return Ok(true),
                Some(EXT_ISSUING_DISTRIBUTION_POINT) => {
                    let value = x.last().ok_or_else(bad_reason)?.octets("issuingDistributionPoint")?;
                    // onlyContainsUserCerts [1], onlyContainsCACerts [2], onlySomeReasons [3],
                    // indirectCRL [4], onlyContainsAttributeCerts [5]; a distributionPoint [0] alone
                    // covers every certificate. A boolean given as FALSE limits nothing.
                    let idp = Tlv::parse_all(&value)?.children()?;
                    let scoped = idp.iter().any(|f| f.tag == tag::ctx(0));
                    for field in idp {
                        let limits = |n: u8| field.tag == tag::ctx_prim(n);
                        // A list of only user certificates is complete for a v3 end-entity
                        // certificate, and one of only CA certificates for a v3 CA certificate
                        // (RFC 5280 §5.2.5: neither covers a v1 or v2 certificate), unless a
                        // distribution point narrows it further, which is not matched here.
                        let kind = if ca { limits(2) } else { limits(1) };
                        let covers = kind && v3 && !scoped;
                        if !covers && (1..=5).any(limits) && (field.tag == tag::ctx_prim(3) || field.value.iter().any(|b| *b != 0)) {
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(false)
    };
    partial().unwrap_or(true)
}

/// For each of the `count` SingleResponses in the signed `ResponseData`, in order, whether its
/// revoked status may not be a permanent revocation (see [`not_permanent`]). Each flag is read
/// at parse time and kept with its response, so it stays with the entry it was read from.
fn ocsp_revocations_may_be_lifted(tbs: &[u8], count: usize) -> Vec<bool> {
    // RevokedInfo ::= SEQUENCE { revocationTime, revocationReason [0] EXPLICIT CRLReason OPTIONAL },
    // carried under the IMPLICIT [1] tag. Anything after the time other than that one field
    // cannot be read.
    let reason = |single: &Tlv| -> Result<Option<u64>, SignError> {
        let s = single.children()?;
        let Some(info) = s.get(1).filter(|t| t.tag == tag::ctx(1)) else { return Ok(None) };
        match info.children()?.as_slice() {
            [_] => Ok(None),
            [_, r] if r.tag == tag::ctx(0) => Ok(Some(r.inner()?.enumerated()?)),
            _ => Err(bad_reason()),
        }
    };
    let singles = || -> Result<Vec<bool>, SignError> {
        let fields = Tlv::parse_all(tbs)?.children()?;
        // [0] version, responderID and producedAt come first; the responses are the SEQUENCE
        // after the time.
        let Some(time) = fields.iter().position(|t| t.tag == tag::UTC_TIME || t.tag == tag::GENERALIZED_TIME) else { return Err(bad_reason()) };
        let Some(list) = fields.get(time + 1) else { return Err(bad_reason()) };
        let singles = list.children()?;
        if singles.len() != count {
            return Err(bad_reason());
        }
        Ok(singles.iter().map(|s| not_permanent(reason(s))).collect())
    };
    singles().unwrap_or_else(|_| vec![true; count])
}

/// Verify `signature` over the raw `signed` bytes with `key`, where the signature's algorithm
/// identifier names the digest.
fn verify_signature(signed: &[u8], alg_raw: &[u8], signature: &[u8], key: &PublicKey) -> bool {
    let Ok(alg) = Tlv::parse_all(alg_raw) else { return false };
    let Ok((scheme, Some(digest))) = keys::signature_algorithm(&alg) else { return false };
    let d = digest.digest(&[signed]);
    key.verify(scheme, digest, &d, signature).unwrap_or(false)
}

// ── X.509 CertificateList (CRL) ─────────────────────────────────────────────────────────────

/// A parsed CRL (RFC 5280 §5.1).
pub struct CertificateList {
    tbs: Vec<u8>,
    sig_alg: Vec<u8>,
    signature: Vec<u8>,
    pub issuer_raw: Vec<u8>,
    pub this_update: Time,
    pub next_update: Option<Time>,
    /// (serial, revocation date), top to bottom.
    pub revoked: Vec<(Vec<u8>, Time)>,
}

impl CertificateList {
    pub fn parse(bytes: &[u8]) -> Result<CertificateList, SignError> {
        let parsed = craft_pkcs7::revocation::CertificateList::parse(bytes).map_err(crate::der::app_error)?.into_parts();
        Ok(Self {
            tbs: parsed.tbs,
            sig_alg: parsed.sig_alg,
            signature: parsed.signature,
            issuer_raw: parsed.issuer_raw,
            this_update: parsed.this_update,
            next_update: parsed.next_update,
            revoked: parsed.revoked,
        })
    }

    // Retained parity oracle: original CRL parser by Justin John (4d0078aeff).
    #[cfg(test)]
    fn parse_legacy(bytes: &[u8]) -> Result<CertificateList, SignError> {
        if bytes.is_empty() || bytes.len() > MAX_EVIDENCE {
            return Err(bad("CRL is empty or exceeds the 2 MiB limit"));
        }
        let parts = Tlv::parse_all(bytes)?.expect(tag::SEQUENCE, "CertificateList")?.children()?;
        let [tbs, alg, sig] = parts.as_slice() else { return Err(bad("CertificateList")) };
        let mut f = tbs.children()?.into_iter().peekable();
        if f.peek().is_some_and(|t| t.tag == tag::INTEGER) {
            f.next(); // version
        }
        let _alg = f.next().ok_or_else(|| bad("tbsCertList"))?;
        let issuer = f.next().ok_or_else(|| bad("tbsCertList"))?.raw.to_vec();
        let this_update = f.next().ok_or_else(|| bad("tbsCertList"))?.time()?;
        let mut next_update = None;
        if f.peek().is_some_and(|t| t.tag == tag::UTC_TIME || t.tag == tag::GENERALIZED_TIME) {
            next_update = f.next().map(|t| t.time()).transpose()?;
        }
        let mut revoked = Vec::new();
        if f.peek().is_some_and(|t| t.tag == tag::SEQUENCE) {
            for entry in f.next().ok_or_else(|| bad("revokedCertificates"))?.children()? {
                let e = entry.children()?;
                let serial = e.first().ok_or_else(|| bad("revoked entry"))?.uint_bytes().to_vec();
                let at = e.get(1).ok_or_else(|| bad("revoked entry"))?.time()?;
                revoked.push((serial, at));
            }
        }
        Ok(CertificateList {
            tbs: tbs.raw.to_vec(),
            sig_alg: alg.raw.to_vec(),
            signature: sig.bits()?.to_vec(),
            issuer_raw: issuer,
            this_update,
            next_update,
            revoked,
        })
    }

    /// Check `cert` against this CRL at `at`. The CRL must be issued by `cert`'s issuer, its
    /// signature must verify with the issuer's key. An entry dated at or before `at` revokes
    /// whatever the CRL's own window: a list issued later, as long-term validation evidence
    /// is, still proves the revocation, unless the entry is a `certificateHold` or a
    /// `removeFromCRL`, neither of which is permanent. Otherwise `at` must fall inside its window.
    pub fn check(&self, cert: &Certificate, issuer: &Certificate, at: Time) -> RevocationStatus {
        if self.issuer_raw != issuer.subject.raw || issuer.subject.raw != cert.issuer.raw {
            return RevocationStatus::Unknown;
        }
        if !verify_signature(&self.tbs, &self.sig_alg, &self.signature, &issuer.public_key) {
            return RevocationStatus::Unknown;
        }
        let entry = self.revoked.iter().find(|(serial, _)| strip(serial) == strip(&cert.serial));
        if let Some((_, t)) = entry
            && *t <= at
            && !crl_entry_may_be_lifted(&self.tbs, &cert.serial)
        {
            return RevocationStatus::Revoked { at: *t };
        }
        if !valid_in_window(self.this_update, self.next_update, at) {
            return RevocationStatus::Unknown;
        }
        match entry {
            Some((_, t)) => RevocationStatus::Revoked { at: *t },
            // A list that is not the issuer's whole list says nothing about a serial it omits.
            None if crl_is_partial(&self.tbs, cert.is_ca, cert.version >= 2) => RevocationStatus::Unknown,
            None => RevocationStatus::Good,
        }
    }
}

/// The CRLs that can revoke a delegated OCSP responder certified by one issuer. Each list is
/// authenticated once here, however many OCSP responses are then checked.
pub struct ResponderCrls {
    /// The revoked serials of the kept lists, without a leading zero byte.
    serials: HashSet<Vec<u8>>,
    complete: bool,
}

impl ResponderCrls {
    /// Keep the lists in `crls` that `issuer` issued and signed. No window is required: a
    /// list that names the responder says its key was withdrawn, whenever the list is read.
    /// `complete` says whether `crls` is all of the evidence: when a cap left some unread, a
    /// list that would revoke the responder may be among them.
    pub fn new(crls: &[CertificateList], issuer: &Certificate, complete: bool) -> Self {
        let mut kept = ResponderCrls { serials: HashSet::new(), complete };
        for list in crls {
            kept.add(list, issuer);
        }
        kept
    }

    /// Keep `list`'s revoked serials when `issuer` issued and signed it, so a caller can drop
    /// the list itself before reading the next.
    pub fn add(&mut self, list: &CertificateList, issuer: &Certificate) {
        if list.issuer_raw == issuer.subject.raw && verify_signature(&list.tbs, &list.sig_alg, &list.signature, &issuer.public_key) {
            self.serials.extend(list.revoked.iter().map(|(serial, _)| strip(serial).to_vec()));
        }
    }

    /// Record that some evidence was left unread, so a responder cannot be shown unrevoked.
    pub fn mark_incomplete(&mut self) {
        self.complete = false;
    }

    /// No CRLs, and none left unread.
    pub fn none() -> Self {
        ResponderCrls { serials: HashSet::new(), complete: true }
    }

    /// Whether one of the lists names `cert`, which the same issuer certified. The revocation
    /// date is not compared with `producedAt`: the responder writes that time itself, so a
    /// revoked key could backdate it.
    fn revokes(&self, cert: &Certificate) -> bool {
        self.serials.contains(strip(&cert.serial))
    }
}

// ── OCSP BasicOCSPResponse ──────────────────────────────────────────────────────────────────

/// One `CertID` (RFC 6960 §4.1.1): hashes of the issuer's name and key, and the serial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertId {
    pub hash_alg: DigestAlg,
    pub issuer_name_hash: Vec<u8>,
    pub issuer_key_hash: Vec<u8>,
    pub serial: Vec<u8>,
}

impl CertId {
    /// The `CertID` naming `cert` as issued by `issuer`, using `hash_alg`.
    pub fn build(cert: &Certificate, issuer: &Certificate, hash_alg: DigestAlg) -> CertId {
        CertId {
            hash_alg,
            issuer_name_hash: hash_alg.digest(&[&cert.issuer.raw]),
            issuer_key_hash: hash_alg.digest(&[&issuer.public_key.key_bits()]),
            serial: cert.serial.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CertStatus {
    Good,
    Revoked(Time),
    Unknown,
}

/// One SingleResponse: the status of one certificate at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SingleResponse {
    pub cert_id: CertId,
    status: CertStatus,
    pub this_update: Time,
    pub next_update: Option<Time>,
    /// The signed reason, read when the response was parsed, says a revoked status may be a
    /// hold or a removal rather than a permanent revocation.
    may_be_lifted: bool,
}

enum ResponderId {
    ByName(Vec<u8>),
    ByKey(Vec<u8>),
}

/// A parsed OCSP response (RFC 6960 §4.2.1): the responder's identity, per-certificate
/// responses, and the delegated responder's certificate when it is embedded.
pub struct OcspResponse {
    tbs: Vec<u8>,
    /// When the responder signed the response (`producedAt`), read from the signed `tbs`.
    produced_at: Option<Time>,
    sig_alg: Vec<u8>,
    signature: Vec<u8>,
    responder_id: ResponderId,
    pub responses: Vec<SingleResponse>,
    responder_cert: Option<Certificate>,
}

impl OcspResponse {
    pub fn parse(bytes: &[u8]) -> Result<OcspResponse, SignError> {
        use craft_pkcs7::revocation as shared;
        let parsed = shared::OcspResponse::parse(bytes).map_err(crate::der::app_error)?.into_parts();
        let responder_id = match parsed.responder_id {
            shared::ResponderId::ByName(v) => ResponderId::ByName(v),
            shared::ResponderId::ByKey(v) => ResponderId::ByKey(v),
        };
        let lifted = ocsp_revocations_may_be_lifted(&parsed.tbs, parsed.responses.len());
        let responses = parsed
            .responses
            .into_iter()
            .zip(lifted)
            .map(|(response, may_be_lifted)| {
                let (id, status, this_update, next_update) = response.into_parts();
                let hash_alg = match id.hash_alg {
                    craft_pkcs7::DigestAlg::Sha1 => DigestAlg::Sha1,
                    craft_pkcs7::DigestAlg::Sha224 => DigestAlg::Sha224,
                    craft_pkcs7::DigestAlg::Sha256 => DigestAlg::Sha256,
                    craft_pkcs7::DigestAlg::Sha384 => DigestAlg::Sha384,
                    craft_pkcs7::DigestAlg::Sha512 => DigestAlg::Sha512,
                    craft_pkcs7::DigestAlg::Sha512_224 => DigestAlg::Sha512_224,
                    craft_pkcs7::DigestAlg::Sha512_256 => DigestAlg::Sha512_256,
                    craft_pkcs7::DigestAlg::Sha3_224 => DigestAlg::Sha3_224,
                    craft_pkcs7::DigestAlg::Sha3_256 => DigestAlg::Sha3_256,
                    craft_pkcs7::DigestAlg::Sha3_384 => DigestAlg::Sha3_384,
                    craft_pkcs7::DigestAlg::Sha3_512 => DigestAlg::Sha3_512,
                    craft_pkcs7::DigestAlg::Ripemd160 => DigestAlg::Ripemd160,
                };
                let cert_id = CertId { hash_alg, issuer_name_hash: id.issuer_name_hash, issuer_key_hash: id.issuer_key_hash, serial: id.serial };
                let status = match status {
                    shared::CertStatus::Good => CertStatus::Good,
                    shared::CertStatus::Revoked(at) => CertStatus::Revoked(at),
                    shared::CertStatus::Unknown => CertStatus::Unknown,
                };
                SingleResponse { cert_id, status, this_update, next_update, may_be_lifted }
            })
            .collect();
        Ok(Self {
            produced_at: produced_at(&parsed.tbs),
            tbs: parsed.tbs,
            sig_alg: parsed.sig_alg,
            signature: parsed.signature,
            responder_id,
            responses,
            responder_cert: parsed.responder_cert.map(Certificate::from_shared),
        })
    }

    #[cfg(test)]
    fn parse_legacy(bytes: &[u8]) -> Result<OcspResponse, SignError> {
        if bytes.is_empty() || bytes.len() > MAX_EVIDENCE {
            return Err(bad("OCSP response is empty or exceeds the 2 MiB limit"));
        }
        let resp = Tlv::parse_all(bytes)?.expect(tag::SEQUENCE, "OCSPResponse")?.children()?;
        let status = resp.first().ok_or_else(|| bad("missing responseStatus"))?.enumerated()?;
        if status != 0 {
            return Err(bad(format!("responder reported an error (status {status})")));
        }
        let response_bytes =
            resp.get(1).ok_or_else(|| bad("successful response has no responseBytes"))?.expect(tag::ctx(0), "responseBytes")?.inner()?.children()?;
        let [type_oid, wrapped] = response_bytes.as_slice() else { return Err(bad("responseBytes")) };
        if type_oid.oid()? != ID_PKIX_OCSP_BASIC {
            return Err(bad("unsupported response type"));
        }
        let basic = Tlv::parse_all(wrapped.value)?.expect(tag::SEQUENCE, "BasicOCSPResponse")?.children()?;
        let mut it = basic.into_iter();
        let tbs = it.next().ok_or_else(|| bad("BasicOCSPResponse"))?;
        let alg = it.next().ok_or_else(|| bad("BasicOCSPResponse"))?;
        let signature = it.next().ok_or_else(|| bad("BasicOCSPResponse"))?.expect(tag::BIT_STRING, "signature")?.bits()?.to_vec();
        let mut responder_cert = None;
        for t in it {
            if t.tag == tag::ctx(0) {
                for c in t.children()? {
                    if c.tag == tag::SEQUENCE
                        && let Ok(cert) = Certificate::parse_legacy(c.raw)
                    {
                        responder_cert.get_or_insert(cert);
                    }
                }
            }
        }
        let fields = tbs.children()?;
        let mut f = fields.into_iter().peekable();
        if f.peek().is_some_and(|t| t.tag == tag::ctx(0)) {
            f.next(); // version
        }
        let rid = f.next().ok_or_else(|| bad("ResponseData"))?;
        let responder_id = match rid.tag {
            t if t == tag::ctx(1) => ResponderId::ByName(rid.value.to_vec()),
            t if t == tag::ctx(2) => ResponderId::ByKey(Tlv::parse_all(rid.value)?.expect(tag::OCTET_STRING, "byKey responderID")?.value.to_vec()),
            _ => return Err(bad("responderID")),
        };
        let produced_at = Some(f.next().ok_or_else(|| bad("ResponseData"))?.time()?);
        let mut responses = Vec::new();
        for single in f.next().ok_or_else(|| bad("ResponseData"))?.children()? {
            let s = single.children()?;
            let cert_id_fields = s.first().ok_or_else(|| bad("SingleResponse"))?.children()?;
            let [hash_alg, name_hash, key_hash, serial] = cert_id_fields.as_slice() else { return Err(bad("CertID")) };
            let alg_oid = hash_alg.children()?.first().ok_or_else(|| bad("CertID"))?.oid()?;
            let Some(hash_alg) = DigestAlg::from_oid(&alg_oid) else { return Err(bad("unsupported CertID hash")) };
            let cert_id = CertId {
                hash_alg,
                issuer_name_hash: name_hash.value.to_vec(),
                issuer_key_hash: key_hash.value.to_vec(),
                serial: serial.uint_bytes().to_vec(),
            };
            let status = match s.get(1).map(|t| t.tag) {
                // RFC 6960 §4.2.1: CertStatus is CHOICE with IMPLICIT tags — good [0] NULL,
                // revoked [1] RevokedInfo (the value is the RevokedInfo's own contents),
                // unknown [2] UnknownInfo.
                Some(t) if t == tag::ctx_prim(0) => CertStatus::Good,
                Some(t) if t == tag::ctx(1) => {
                    let info = s.get(1).unwrap_or(&single);
                    let (date, _) = Tlv::parse(info.value)?;
                    CertStatus::Revoked(date.time()?)
                }
                Some(t) if t == tag::ctx_prim(2) => CertStatus::Unknown,
                _ => return Err(bad("certStatus")),
            };
            let this_update = s.get(2).ok_or_else(|| bad("SingleResponse"))?.time()?;
            let next_update = s.get(3).filter(|t| t.tag == tag::ctx(0)).map(|t| t.inner().and_then(|g| g.time())).transpose()?;
            responses.push(SingleResponse { cert_id, status, this_update, next_update, may_be_lifted: false });
        }
        let lifted = ocsp_revocations_may_be_lifted(tbs.raw, responses.len());
        for (r, lifted) in responses.iter_mut().zip(lifted) {
            r.may_be_lifted = lifted;
        }
        Ok(OcspResponse { tbs: tbs.raw.to_vec(), produced_at, sig_alg: alg.raw.to_vec(), signature, responder_id, responses, responder_cert })
    }

    /// Check `cert` (issued by `issuer`) at `at`. The responder must be the issuer itself, or
    /// a delegated responder with the OCSP-signing EKU whose certificate is issued by the
    /// issuer and valid at `at`; the response signature and CertID must match. A revoked status
    /// dated at or before `at` and not a `certificateHold` revokes whatever the response's
    /// window; otherwise `at` must fall inside it.
    pub fn check(&self, cert: &Certificate, issuer: &Certificate, at: Time) -> RevocationStatus {
        self.check_with_crls(cert, issuer, at, &ResponderCrls::none())
    }

    /// [`check`](Self::check), where a delegated responder must also be valid at `at` and at
    /// the response's `producedAt`, and not revoked by any of `crls` (the CRLs that came with
    /// the response), unless it carries id-pkix-ocsp-nocheck (RFC 6960 §4.2.2.2.1). When
    /// `crls` is not complete, such a responder cannot be shown unrevoked, so its answer
    /// counts for nothing.
    pub fn check_with_crls(&self, cert: &Certificate, issuer: &Certificate, at: Time, crls: &ResponderCrls) -> RevocationStatus {
        // Who signed the response? The issuer identified by responderID, or a delegated,
        // embedded responder identified the same way. Which of the two it is comes from that
        // choice, never from the embedded certificate's names, which anyone can copy.
        let (responder, delegated): (Option<&Certificate>, bool) = match &self.responder_id {
            ResponderId::ByName(name) => {
                if *name == issuer.subject.raw {
                    (Some(issuer), false)
                } else {
                    (self.responder_cert.as_ref().filter(|c| *name == c.subject.raw), true)
                }
            }
            ResponderId::ByKey(hash) => {
                if *hash == DigestAlg::Sha1.digest(&[&issuer.public_key.key_bits()]) {
                    (Some(issuer), false)
                } else {
                    (self.responder_cert.as_ref().filter(|c| *hash == DigestAlg::Sha1.digest(&[&c.public_key.key_bits()])), true)
                }
            }
        };
        let Some(responder) = responder else { return RevocationStatus::Unknown };
        // A delegated responder must carry the OCSP-signing EKU and be issued by the issuer.
        if delegated {
            if responder.issuer.raw != issuer.subject.raw || !responder.signed_by(&issuer.public_key) {
                return RevocationStatus::Unknown;
            }
            if !responder.extended_key_usage.as_ref().is_some_and(|e| e.iter().any(|o| o == EKU_OCSP_SIGNING)) {
                return RevocationStatus::Unknown;
            }
            // Its certificate must be valid, and not revoked by the evidence beside it: an
            // expired or revoked responder key proves nothing. It must be valid both when the
            // answer is used and when it says it signed it. `producedAt` alone is not enough:
            // the responder writes it, so a retired key could backdate it.
            let Some(produced) = self.produced_at else { return RevocationStatus::Unknown };
            if !responder.valid_at(at) || !responder.valid_at(produced) {
                return RevocationStatus::Unknown;
            }
            if !responder.has_extension(OCSP_NOCHECK) && (!crls.complete || crls.revokes(responder)) {
                return RevocationStatus::Unknown;
            }
        }
        if !verify_signature(&self.tbs, &self.sig_alg, &self.signature, &responder.public_key) {
            return RevocationStatus::Unknown;
        }
        // Find the SingleResponse for this certificate: the CertID hashes must recompute.
        let single = self.responses.iter().find(|r| {
            let name_hash = r.cert_id.hash_alg.digest(&[&cert.issuer.raw]);
            let key_hash = r.cert_id.hash_alg.digest(&[&issuer.public_key.key_bits()]);
            name_hash == r.cert_id.issuer_name_hash && key_hash == r.cert_id.issuer_key_hash && strip(&r.cert_id.serial) == strip(&cert.serial)
        });
        let Some(single) = single else { return RevocationStatus::Unknown };
        // A response produced after `at`, as long-term validation evidence is, still proves a
        // revocation it dates at or before `at`, unless it is a hold or a removal, neither of
        // which is permanent.
        if let CertStatus::Revoked(t) = single.status
            && t <= at
            && !single.may_be_lifted
        {
            return RevocationStatus::Revoked { at: t };
        }
        if !valid_in_window(single.this_update, single.next_update, at) {
            return RevocationStatus::Unknown;
        }
        match single.status {
            CertStatus::Good => RevocationStatus::Good,
            CertStatus::Revoked(at) => RevocationStatus::Revoked { at },
            CertStatus::Unknown => RevocationStatus::Unknown,
        }
    }
}

#[cfg(test)]
mod shared_ocsp_tests {
    use super::*;
    use crate::der;

    fn compare(bytes: &[u8]) {
        match (OcspResponse::parse(bytes), OcspResponse::parse_legacy(bytes)) {
            (Ok(a), Ok(b)) => {
                assert_eq!(
                    (a.tbs, a.sig_alg, a.signature, a.responses, a.responder_cert),
                    (b.tbs, b.sig_alg, b.signature, b.responses, b.responder_cert)
                );
                match (a.responder_id, b.responder_id) {
                    (ResponderId::ByName(a), ResponderId::ByName(b)) | (ResponderId::ByKey(a), ResponderId::ByKey(b)) => assert_eq!(a, b),
                    _ => panic!("responder identifier changed"),
                }
            }
            (Err(a), Err(b)) => assert_eq!(format!("{a:?}"), format!("{b:?}")),
            _ => panic!("shared and retained OCSP parsers disagree"),
        }
    }

    #[test]
    fn standard_certificate_wrapper_intentionally_improves_on_legacy() -> Result<(), SignError> {
        let date = Time { year: 2026, month: 6, day: 15, hour: 12, minute: 0, second: 0 };
        let cert = crate::pkcs12::open(include_bytes!("../tests/data/ec-p256.p12"), "test")?.certificate;
        let hash = DigestAlg::Sha256;
        let id = der::seq(&[&hash.algorithm(), &der::octets(&[1]), &der::octets(&[2]), &der::uint(&[0x80])]);
        let single = der::seq(&[&id, &der::tlv(tag::ctx_prim(0), &[]), &date.encode()]);
        let identity = der::tlv(tag::ctx(1), &cert.subject.raw);
        let tbs = der::seq(&[&identity, &date.encode(), &der::seq(&[&single])]);
        let basic = der::seq(&[&tbs, &hash.algorithm(), &der::bit_string(&[1, 2, 3]), &der::explicit(0, &der::seq(&[&cert.raw]))]);
        let response =
            der::seq(&[&der::tlv(tag::ENUMERATED, &[0]), &der::explicit(0, &der::seq(&[&der::oid(ID_PKIX_OCSP_BASIC), &der::octets(&basic)]))]);
        let parsed = OcspResponse::parse(&response)?;
        let legacy = OcspResponse::parse_legacy(&response)?;
        // Deliberate correction from shared #2245: the frozen oracle dropped the RFC 6960
        // SEQUENCE OF wrapper. Keep that baseline unchanged rather than hiding the difference.
        assert_eq!(parsed.responder_cert.as_ref(), Some(&cert));
        assert!(legacy.responder_cert.is_none());
        assert_eq!(parsed.responses, legacy.responses);
        // Finding a certificate must not make this fabricated response trusted.
        assert_eq!(parsed.check(&cert, &cert, date), RevocationStatus::Unknown);
        Ok(())
    }

    #[test]
    fn shared_ocsp_matches_status_digest_identity_and_error_policy() {
        let date = Time { year: 2026, month: 6, day: 15, hour: 12, minute: 0, second: 0 };
        let cert = crate::pkcs12::open(include_bytes!("../tests/data/ec-p256.p12"), "test").unwrap().certificate;
        let statuses = [der::tlv(tag::ctx_prim(0), &[]), der::tlv(tag::ctx(1), &date.encode()), der::tlv(tag::ctx_prim(2), &[])];
        let identities = [der::tlv(tag::ctx(1), &cert.subject.raw), der::tlv(tag::ctx(2), &der::octets(&[1, 2, 3]))];
        for hash in DigestAlg::ALL {
            for status in &statuses {
                for identity in &identities {
                    let id = der::seq(&[&hash.algorithm(), &der::octets(&[1]), &der::octets(&[2]), &der::uint(&[0x80])]);
                    let single = der::seq(&[&id, status, &date.encode(), &der::explicit(0, &date.encode())]);
                    let tbs = der::seq(&[identity, &date.encode(), &der::seq(&[&single])]);
                    // Preserve the existing parser's accepted direct certificate sequence form.
                    let basic = der::seq(&[&tbs, &hash.algorithm(), &der::bit_string(&[1, 2, 3]), &der::explicit(0, &cert.raw)]);
                    let response = der::seq(&[
                        &der::tlv(tag::ENUMERATED, &[0]),
                        &der::explicit(0, &der::seq(&[&der::oid(ID_PKIX_OCSP_BASIC), &der::octets(&basic)])),
                    ]);
                    compare(&response);
                    for end in [0, 1, response.len() / 2, response.len() - 1] {
                        compare(&response[..end]);
                    }
                    // Mutate each byte in one representative record, keeping test cost bounded.
                    if hash == DigestAlg::Sha256 && status == &statuses[0] && identity == &identities[0] {
                        for i in 0..response.len() {
                            let mut mutated = response.clone();
                            mutated[i] ^= 0x80;
                            compare(&mutated);
                        }
                    }
                }
            }
        }
        compare(&vec![0; MAX_EVIDENCE]);
        compare(&vec![0; MAX_EVIDENCE + 1]);
        compare(&der::seq(&[&der::tlv(tag::ENUMERATED, &[1])]));
    }
}

#[cfg(test)]
mod shared_crl_tests {
    use super::*;
    use crate::der;

    #[test]
    fn shared_crl_parser_matches_retained_app_reader() {
        let date = Time { year: 2026, month: 6, day: 15, hour: 12, minute: 0, second: 0 };
        let algorithm = DigestAlg::Sha256.algorithm();
        let tbs = der::seq(&[
            &der::int(1),
            &algorithm,
            &der::seq(&[]),
            &date.encode(),
            &date.encode(),
            &der::seq(&[&der::seq(&[&der::uint(&[0x80]), &date.encode()])]),
        ]);
        let valid = der::seq(&[&tbs, &algorithm, &der::bit_string(&[1, 2, 3])]);
        let compare = |bytes: &[u8]| match (CertificateList::parse(bytes), CertificateList::parse_legacy(bytes)) {
            (Ok(a), Ok(b)) => {
                assert_eq!(
                    (a.tbs, a.sig_alg, a.signature, a.issuer_raw, a.this_update, a.next_update, a.revoked),
                    (b.tbs, b.sig_alg, b.signature, b.issuer_raw, b.this_update, b.next_update, b.revoked)
                );
            }
            (Err(a), Err(b)) => assert_eq!(format!("{a:?}"), format!("{b:?}")),
            _ => panic!("shared and retained CRL parsers disagree"),
        };
        for end in 0..=valid.len() {
            compare(&valid[..end]);
        }
        for i in 0..valid.len() {
            let mut mutated = valid.clone();
            mutated[i] ^= 0x80;
            compare(&mutated);
        }
        compare(&vec![0; MAX_EVIDENCE]);
        compare(&vec![0; MAX_EVIDENCE + 1]);
    }
}

#[cfg(test)]
mod partial_crl_tests {
    use super::*;
    use crate::der;

    /// A `tbsCertList`-shaped sequence whose `crlExtensions` are one extension `oid` with `value`.
    fn tbs_with(oid: &str, value: &[u8]) -> Vec<u8> {
        let extension = der::seq(&[&der::oid(oid), &der::octets(value)]);
        der::seq(&[&der::int(1), &der::explicit(0, &der::seq(&[&extension]))])
    }

    /// A list that leaves a serial out proves nothing about it unless it covers every certificate
    /// like the checked one.
    #[test]
    fn delta_and_limited_lists_do_not_prove_a_certificate_good() {
        assert!(!crl_is_partial(&der::seq(&[&der::int(1)]), false, true), "no extensions");
        assert!(crl_is_partial(&tbs_with(EXT_DELTA_CRL_INDICATOR, &der::int(5)), false, true), "a delta CRL");
        // onlyContainsUserCerts [1] TRUE leaves out CA certificates, onlyContainsCACerts [2] TRUE
        // end-entity ones; indirectCRL [4] and onlyContainsAttributeCerts [5] TRUE leave out both.
        let only = |n: u8| tbs_with(EXT_ISSUING_DISTRIBUTION_POINT, &der::seq(&[&der::tlv(tag::ctx_prim(n), &[0xff])]));
        assert!(crl_is_partial(&only(1), true, true) && !crl_is_partial(&only(1), false, true), "[1]");
        assert!(crl_is_partial(&only(2), false, true) && !crl_is_partial(&only(2), true, true), "[2]");
        for n in [4u8, 5] {
            assert!(crl_is_partial(&only(n), false, true) && crl_is_partial(&only(n), true, true), "[{n}]");
        }
        // Neither kind of list covers a v1 or v2 certificate (RFC 5280 §5.2.5).
        assert!(crl_is_partial(&only(1), false, false) && crl_is_partial(&only(2), true, false), "v1 and v2");
        // A distribution point alone, or a limit given as FALSE, covers every certificate.
        let point = der::tlv(tag::ctx(0), &der::tlv(tag::ctx(0), &der::tlv(tag::ctx_prim(6), b"http://crl")));
        assert!(!crl_is_partial(&tbs_with(EXT_ISSUING_DISTRIBUTION_POINT, &der::seq(&[&point])), false, true));
        let false_limit = der::seq(&[&der::tlv(tag::ctx_prim(1), &[0x00])]);
        assert!(!crl_is_partial(&tbs_with(EXT_ISSUING_DISTRIBUTION_POINT, &false_limit), true, true));
        // A list of one kind for one distribution point is not matched against the certificate's
        // points, so it proves nothing by leaving a serial out.
        let scoped = der::seq(&[&point, &der::tlv(tag::ctx_prim(1), &[0xff])]);
        assert!(crl_is_partial(&tbs_with(EXT_ISSUING_DISTRIBUTION_POINT, &scoped), false, true));
    }
}
