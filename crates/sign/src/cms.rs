//! CMS SignedData (RFC 5652) as PDF signatures use it: detached (`adbe.pkcs7.detached`,
//! `ETSI.CAdES.detached`) or with the digest encapsulated (`adbe.pkcs7.sha1`).

use crate::SignError;
use crate::der::{self, Time, Tlv, tag};
use crate::keys::{DigestAlg, PrivateKey, Scheme, signature_algorithm};
use crate::x509::{Certificate, ComparableName};

pub const SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
pub const DATA: &str = "1.2.840.113549.1.7.1";
const CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
const MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
const SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
const SIGNING_CERT_V2: &str = "1.2.840.113549.1.9.16.2.47";
const SIGNING_CERT: &str = "1.2.840.113549.1.9.16.2.12";
const TIMESTAMP_TOKEN: &str = "1.2.840.113549.1.9.16.2.14";

/// How a signer names its certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignerId {
    IssuerSerial { issuer: Vec<u8>, serial: Vec<u8> },
    KeyId(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignerInfo {
    pub sid: SignerId,
    pub digest: DigestAlg,
    /// The signed attributes as the SET that was signed (`None`: the signature covers the
    /// content itself).
    pub signed_attrs: Option<Vec<u8>>,
    pub message_digest: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub signing_time: Option<Time>,
    /// The certificate each ESS signing-certificate(-v2) attribute names (CAdES), in the order
    /// of the attributes: the first ESSCertID(v2) of each. At most one of each kind (a second is
    /// refused); empty when there is none.
    pub signing_certificate: Vec<EssCertId>,
    pub scheme: Scheme,
    /// The digest named by the signature algorithm, when it names one.
    pub scheme_digest: Option<DigestAlg>,
    pub signature: Vec<u8>,
    /// An RFC 3161 timestamp token is attached (unsigned attribute).
    pub timestamp: bool,
    /// The attached token's raw CMS bytes, when present.
    pub timestamp_token: Option<Vec<u8>>,
}

/// The signer's certificate as a signing-certificate(-v2) attribute names it (RFC 2634 §5.4,
/// RFC 5035 §4): the hash of the whole certificate and, optionally, its issuer and serial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EssCertId {
    /// SHA-1 for an ESSCertID; the named hash, SHA-256 by default, for an ESSCertIDv2.
    pub digest: DigestAlg,
    pub hash: Vec<u8>,
    /// The issuer's directory name from `issuerSerial`, when it gives one, prepared for comparing
    /// once: every certificate the SID matches is compared with it.
    pub issuer: Option<ComparableName>,
    /// The serial number from `issuerSerial`, when it is present.
    pub serial: Option<Vec<u8>>,
}

impl EssCertId {
    /// Whether `cert` is the certificate this names.
    pub fn names(&self, cert: &Certificate) -> bool {
        self.digest.digest(&[cert.raw.as_slice()]) == self.hash
            && self.serial.as_deref().is_none_or(|s| strip(s) == strip(&cert.serial))
            && self.issuer.as_ref().is_none_or(|i| cert.issuer.same_as(i))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedData {
    pub certificates: Vec<Certificate>,
    pub signer: SignerInfo,
    /// Encapsulated content (`adbe.pkcs7.sha1` carries the document digest here).
    pub content: Option<Vec<u8>>,
    /// `eContentType`, the type of the encapsulated content: data for a PDF signature, TSTInfo
    /// for an RFC 3161 token. The signature does not cover it.
    pub econtent_type: String,
    /// Encoding irregularities that were tolerated (BER instead of DER, …), for the details.
    pub quirks: Vec<&'static str>,
}

/// The X.509 certificates in a SignedData `certificates` field (`[0] IMPLICIT CertificateSet`).
/// Other certificate formats (attribute certificates) and certificates that don't parse are
/// skipped.
fn carried_certificates(set: &Tlv) -> Result<Vec<Certificate>, SignError> {
    let mut out = Vec::new();
    for c in set.children()? {
        if c.tag == tag::SEQUENCE
            && let Ok(cert) = Certificate::parse(c.raw)
        {
            out.push(cert);
        }
    }
    Ok(out)
}

/// The certificates of a PKCS #7 certificate bundle (`.p7b`, `.p7c`): a SignedData with no
/// signers ("degenerate", RFC 5652 §5.2), which is how Windows, Acrobat and certificate
/// authorities hand out a chain or a set of CA certificates. Signers and CRLs, if present, are
/// ignored; only the certificates are read. DER or BER.
pub fn certificate_bundle(bytes: &[u8]) -> Result<Vec<Certificate>, SignError> {
    let (ci, rest) = Tlv::parse_ber(bytes)?;
    // A trust file is the bundle alone: bytes after it mean a damaged or spliced file.
    if !rest.is_empty() {
        return Err(bad("data after the bundle"));
    }
    let ci = ci.expect(tag::SEQUENCE, "ContentInfo")?.children()?;
    let [ct, content] = ci.as_slice() else { return Err(bad("ContentInfo")) };
    if ct.oid()? != SIGNED_DATA {
        return Err(bad("not SignedData"));
    }
    let sd = content.expect(tag::ctx(0), "content")?.inner()?.children()?;
    // version, digestAlgorithms, encapContentInfo, the optional [0] certificates and [1] CRLs,
    // then signerInfos (RFC 5652 §5.1).
    let [version, digests, encap, middle @ .., signers] = sd.as_slice() else { return Err(bad("SignedData")) };
    let shape = [(version, tag::INTEGER), (digests, tag::SET), (encap, tag::SEQUENCE), (signers, tag::SET)];
    // At most one [0] certificates and one [1] CRLs, in that order.
    const CERTS: u8 = tag::ctx(0);
    const CRLS: u8 = tag::ctx(1);
    let middle_ok = matches!(middle.iter().map(|t| t.tag).collect::<Vec<_>>().as_slice(), [] | [CERTS] | [CRLS] | [CERTS, CRLS]);
    // encapContentInfo starts with its eContentType OID.
    let encap_ok = encap.children()?.first().is_some_and(|t| t.tag == tag::OID);
    if shape.iter().any(|(t, want)| t.tag != *want) || !middle_ok || !encap_ok {
        return Err(bad("SignedData"));
    }
    let mut certificates = Vec::new();
    for t in middle.iter().filter(|t| t.tag == tag::ctx(0)) {
        certificates.extend(carried_certificates(t)?);
    }
    if certificates.is_empty() {
        return Err(bad("the bundle holds no certificate"));
    }
    Ok(certificates)
}

fn bad(what: &str) -> SignError {
    SignError::Malformed(format!("CMS: {what}"))
}

impl SignedData {
    /// Parse a `ContentInfo` holding SignedData. Bytes after it (a PDF placeholder's zero
    /// padding) are ignored.
    pub fn parse(bytes: &[u8]) -> Result<SignedData, SignError> {
        // CMS from DocuSign, Documenso, Windows and `openssl cms -stream` is BER (indefinite lengths,
        // segmented strings). Only its structure is read this way: certificates and signed
        // attributes are still verified over their own exact bytes.
        let (ci, _) = Tlv::parse_ber(bytes)?;
        let mut quirks = Vec::new();
        if ci.is_indefinite() {
            quirks.push("The signature is BER-encoded (indefinite lengths) rather than DER; it was read leniently.");
        }
        let ci = ci.expect(tag::SEQUENCE, "ContentInfo")?.children()?;
        let [ct, content] = ci.as_slice() else { return Err(bad("ContentInfo")) };
        if ct.oid()? != SIGNED_DATA {
            return Err(bad("not SignedData"));
        }
        let sd = content.expect(tag::ctx(0), "content")?.inner()?.children()?;
        let mut it = sd.into_iter();
        let _version = it.next();
        let _digest_algs = it.next();
        let encap = it.next().ok_or_else(|| bad("encapContentInfo"))?.children()?;
        let econtent_type = encap.first().ok_or_else(|| bad("eContentType"))?.oid()?;
        let content = match encap.get(1) {
            Some(c) if c.tag == tag::ctx(0) => {
                // BER signers may split the content into a constructed OCTET STRING.
                let inner = c.inner()?;
                if inner.tag != tag::OCTET_STRING {
                    quirks.push("The signed content is a constructed (segmented) OCTET STRING, as BER allows; it was read anyway.");
                }
                Some(inner.octets("eContent")?.into_owned())
            }
            _ => None,
        };
        let mut certificates = Vec::new();
        let mut signer_infos = None;
        for t in it {
            match t.tag {
                t2 if t2 == tag::ctx(0) => certificates.extend(carried_certificates(&t)?),
                tag::SET => signer_infos = Some(t),
                _ => {}
            }
        }
        let infos = signer_infos.ok_or_else(|| bad("no signerInfos"))?.children()?;
        let si = infos.first().ok_or_else(|| bad("no signer"))?;
        let signer = parse_signer(si)?;
        // RFC 5652 §11.1: the content-type attribute names the type of the encapsulated content.
        // The signature covers the attribute but not `eContentType`, so when they differ, one of
        // them was written wrong or changed after signing.
        if let Some(signed) = &signer.content_type
            && *signed != econtent_type
        {
            return Err(bad("the signed content type is not the encapsulated content type"));
        }
        Ok(SignedData { certificates, signer, content, econtent_type, quirks })
    }

    /// The signer's certificate among those carried. When more than one matches the SID (two
    /// certificates for one key can share a key identifier), the one the signed attributes name.
    pub fn signer_certificate(&self) -> Option<&Certificate> {
        let mut by_sid = self.certificates.iter().filter(|c| match &self.signer.sid {
            SignerId::IssuerSerial { issuer, serial } => &c.issuer.raw == issuer && strip(&c.serial) == strip(serial),
            SignerId::KeyId(k) => c.subject_key_id.as_ref() == Some(k),
        });
        by_sid.clone().find(|c| self.signed_attrs_name(c)).or_else(|| by_sid.next())
    }

    /// Whether the signed attributes name `cert` as the signer's certificate, when they name one.
    /// The SID and the carried certificates are not signed, so without this check a certificate
    /// for the same key with another name could stand in for the one the signer chose.
    pub fn signed_attrs_name(&self, cert: &Certificate) -> bool {
        self.signer.signing_certificate.iter().all(|id| id.names(cert))
    }

    /// Check the signature value with `cert`'s key. `content_digest` is the digest of the
    /// signed content (the document byte ranges) when there are no signed attributes.
    /// `Err(Unsupported)`: the signer's key algorithm can't be checked here.
    pub fn verify_signature(&self, cert: &Certificate, content_digest: &[u8]) -> Result<bool, SignError> {
        self.verify_signature_noting(cert, content_digest, &mut Vec::new())
    }

    /// [`SignedData::verify_signature`], noting in `notes` each encoding irregularity or
    /// disagreement it tolerated. Only meaningful when it returns `Ok(true)`.
    pub fn verify_signature_noting(&self, cert: &Certificate, content_digest: &[u8], notes: &mut Vec<&'static str>) -> Result<bool, SignError> {
        let s = &self.signer;
        // EdDSA signs the message itself: with signed attributes, their DER encoding.
        if s.scheme == Scheme::Ed25519 {
            let Some(attrs) = &s.signed_attrs else {
                return Err(SignError::Unsupported("Ed25519 signature without signed attributes".into()));
            };
            return cert.public_key.verify_message(s.scheme, attrs, &s.signature);
        }
        // The signature algorithm names the digest it used; a bare `rsaEncryption` / `ecPublicKey`
        // uses the SignerInfo's digestAlgorithm. Some signers disagree, so try both.
        let named = s.scheme_digest.unwrap_or(s.digest);
        let mut algs = vec![named];
        if !algs.contains(&s.digest) {
            algs.push(s.digest);
        }
        for alg in algs {
            let digest = match &s.signed_attrs {
                Some(attrs) => alg.digest(&[attrs]),
                None => content_digest.to_vec(),
            };
            // Notes from an attempt that doesn't verify say nothing about the signature.
            let mut attempt = Vec::new();
            if cert.public_key.verify_noting(s.scheme, alg, &digest, &s.signature, &mut attempt)? {
                notes.extend(attempt);
                // The hash of the content and the hash the signature is made with.
                for weak in [s.digest, alg].into_iter().filter_map(DigestAlg::weakness) {
                    if !notes.contains(&weak) {
                        notes.push(weak);
                    }
                }
                if alg != named {
                    notes.push("The signature algorithm and the SignerInfo's digest algorithm name different hashes; the signature was made with the SignerInfo's.");
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn strip(mut b: &[u8]) -> &[u8] {
    while let [0, rest @ ..] = b
        && !rest.is_empty()
    {
        b = rest;
    }
    b
}

fn parse_signer_id(sid: &Tlv<'_>) -> Result<SignerId, SignError> {
    match sid.tag {
        tag::SEQUENCE => {
            let p = sid.children()?;
            let [issuer, serial] = p.as_slice() else { return Err(bad("issuerAndSerialNumber")) };
            if issuer.tag != tag::SEQUENCE || serial.tag != tag::INTEGER || serial.value.is_empty() {
                return Err(bad("issuerAndSerialNumber"));
            }
            Ok(SignerId::IssuerSerial { issuer: issuer.raw.to_vec(), serial: serial.value.to_vec() })
        }
        t if t == tag::ctx_prim(0) => Ok(SignerId::KeyId(sid.value.to_vec())),
        t if t == tag::ctx(0) => {
            let key_id = match sid.inner() {
                Ok(inner) if matches!(inner.tag, tag::OCTET_STRING | tag::OCTET_STRING_SEGMENTS) => inner.octets("sid")?.into_owned(),
                _ => {
                    let mut seg = *sid;
                    seg.tag = tag::OCTET_STRING_SEGMENTS;
                    seg.octets("sid")?.into_owned()
                }
            };
            Ok(SignerId::KeyId(key_id))
        }
        _ => Err(bad("sid")),
    }
}

type SignedAttrs = (Vec<u8>, Option<Vec<u8>>, Option<String>, Option<Time>, Vec<EssCertId>);

/// The first ESSCertID of a SigningCertificate (`v2` false) or the first ESSCertIDv2 of a
/// SigningCertificateV2: the signer's own certificate (RFC 2634 §5.4, RFC 5035 §3).
fn parse_ess_cert_id(value: &Tlv<'_>, v2: bool) -> Result<EssCertId, SignError> {
    let unreadable = || bad("the signing-certificate attribute");
    // SigningCertificate(V2) ::= SEQUENCE { certs SEQUENCE OF ESSCertID(v2), policies OPTIONAL }
    let certs = value.expect(tag::SEQUENCE, "signing certificate")?.children()?;
    let ids = certs.first().ok_or_else(unreadable)?.expect(tag::SEQUENCE, "ESSCertIDs")?.children()?;
    let id = ids.first().ok_or_else(unreadable)?.expect(tag::SEQUENCE, "ESSCertID")?.children()?;
    let mut fields = id.iter();
    let mut field = fields.next().ok_or_else(unreadable)?;
    let mut digest = if v2 { DigestAlg::Sha256 } else { DigestAlg::Sha1 };
    // ESSCertIDv2 ::= SEQUENCE { hashAlgorithm DEFAULT sha256, certHash, issuerSerial OPTIONAL }
    if v2 && field.tag == tag::SEQUENCE {
        let o = field.children()?.first().ok_or_else(unreadable)?.oid()?;
        digest = DigestAlg::from_oid(&o).ok_or_else(|| SignError::Unsupported(format!("signing-certificate hash {o}")))?;
        field = fields.next().ok_or_else(unreadable)?;
    }
    if field.tag != tag::OCTET_STRING {
        return Err(unreadable());
    }
    let hash = field.value.to_vec();
    let (mut issuer, mut serial) = (None, None);
    if let Some(issuer_serial) = fields.next() {
        // IssuerSerial ::= SEQUENCE { issuer GeneralNames, serialNumber CertificateSerialNumber }
        let p = issuer_serial.expect(tag::SEQUENCE, "issuerSerial")?.children()?;
        let [names, number] = p.as_slice() else { return Err(unreadable()) };
        if names.tag != tag::SEQUENCE || number.tag != tag::INTEGER || number.value.is_empty() {
            return Err(unreadable());
        }
        // A directoryName ([4], explicit: Name is a CHOICE) is how a certificate's issuer is named.
        if let Some(name) = names.children()?.into_iter().find(|n| n.tag == tag::ctx(4)) {
            issuer = Some(ComparableName::new(name.inner()?.raw.to_vec()));
        }
        serial = Some(number.value.to_vec());
    }
    Ok(EssCertId { digest, hash, issuer, serial })
}

fn parse_signed_attrs(attrs: &Tlv<'_>) -> Result<SignedAttrs, SignError> {
    // Signed over the DER SET OF, i.e. the same contents with the universal SET tag.
    // (An indefinite-length encoding is re-encoded with a definite length.)
    let mut set = if attrs.is_indefinite() { der::tlv(tag::SET, attrs.value) } else { attrs.raw.to_vec() };
    if let Some(t) = set.first_mut() {
        *t = tag::SET;
    }
    let (mut message_digest, mut content_type, mut signing_time, mut signing_certificate) = (None, None, None, Vec::new());
    let (mut seen_type, mut seen_digest, mut seen_cert, mut seen_cert_v2) = (false, false, false, false);
    for a in attrs.children()? {
        let p = a.children()?;
        let Some(o) = p.first().and_then(|o| o.oid().ok()) else { continue };
        let values = p.get(1).and_then(|v| v.children().ok()).unwrap_or_default();
        // RFC 5652 §11.1 and §11.2: one content-type and one message-digest attribute, each
        // with one value. With a second one, two readers could each take a different value. The
        // same holds for the signing-certificate attributes, one of each kind (RFC 2634 §5.4,
        // RFC 5035 §3); each also costs a hash of the certificate it is checked against, so
        // repeats would let a file ask for any amount of hashing.
        let (seen, what) = match o.as_str() {
            CONTENT_TYPE => (Some(&mut seen_type), "content type"),
            MESSAGE_DIGEST => (Some(&mut seen_digest), "message digest"),
            SIGNING_CERT => (Some(&mut seen_cert), "signing certificate"),
            SIGNING_CERT_V2 => (Some(&mut seen_cert_v2), "signing certificate v2"),
            _ => (None, ""),
        };
        if let Some(seen) = seen
            && (std::mem::replace(seen, true) || values.len() != 1)
        {
            return Err(bad(&format!("the signed attributes must hold one {what} with one value")));
        }
        let value = values.into_iter().next();
        match (o.as_str(), value) {
            (MESSAGE_DIGEST, Some(v)) => message_digest = Some(v.value.to_vec()),
            // A value that is not an OID would skip every content-type check after this.
            (CONTENT_TYPE, Some(v)) => content_type = Some(v.oid()?),
            (SIGNING_TIME, Some(v)) => signing_time = v.time().ok(),
            // One that can't be read can't name the signer's certificate, which the attribute is for.
            (SIGNING_CERT_V2 | SIGNING_CERT, v) => {
                let v = v.ok_or_else(|| bad("the signing-certificate attribute"))?;
                signing_certificate.push(parse_ess_cert_id(&v, o == SIGNING_CERT_V2)?);
            }
            _ => {}
        }
    }
    Ok((set, message_digest, content_type, signing_time, signing_certificate))
}

fn parse_signer(si: &Tlv<'_>) -> Result<SignerInfo, SignError> {
    let f = si.children()?;
    let mut it = f.into_iter();
    let _version = it.next();
    let sid = parse_signer_id(&it.next().ok_or_else(|| bad("sid"))?)?;
    let digest_alg = it.next().ok_or_else(|| bad("digestAlgorithm"))?.children()?;
    let d_oid = digest_alg.first().ok_or_else(|| bad("digestAlgorithm"))?.oid()?;
    let digest = DigestAlg::from_oid(&d_oid).ok_or_else(|| SignError::Unsupported(format!("digest {d_oid}")))?;
    let mut next = it.next().ok_or_else(|| bad("signatureAlgorithm"))?;
    let (mut signed_attrs, mut message_digest, mut content_type, mut signing_time, mut signing_certificate) = (None, None, None, None, Vec::new());
    if next.tag == tag::ctx(0) {
        let (set, md, ct, st, sc) = parse_signed_attrs(&next)?;
        (signed_attrs, message_digest, content_type, signing_time, signing_certificate) = (Some(set), md, ct, st, sc);
        next = it.next().ok_or_else(|| bad("signatureAlgorithm"))?;
    }
    let (scheme, scheme_digest) = signature_algorithm(&next)?;
    let signature = it.next().ok_or_else(|| bad("signature"))?.octets("signature")?.into_owned();
    let (timestamp, timestamp_token) = parse_timestamp_token(it)?;
    Ok(SignerInfo {
        sid,
        digest,
        signed_attrs,
        message_digest,
        content_type,
        signing_time,
        signing_certificate,
        scheme,
        scheme_digest,
        signature,
        timestamp,
        timestamp_token,
    })
}

fn parse_timestamp_token<'a>(it: impl Iterator<Item = Tlv<'a>>) -> Result<(bool, Option<Vec<u8>>), SignError> {
    let mut timestamp = false;
    let mut timestamp_token = None;
    for t in it {
        if t.tag == tag::ctx(1) {
            for a in t.children()? {
                let kids = a.children()?;
                if kids.first().and_then(|o| o.oid().ok()).as_deref() == Some(TIMESTAMP_TOKEN) {
                    timestamp = true;
                    // The value is a SET OF ContentInfo: the token's own encoding.
                    let set = kids.get(1).and_then(|s| s.children().ok());
                    timestamp_token = set.and_then(|c| c.first().copied()).map(|ci| ci.raw.to_vec());
                }
            }
        }
    }
    Ok((timestamp, timestamp_token))
}

fn merge_unsigned_attrs(signer_kids: &[Tlv<'_>], token_attr: Vec<u8>) -> Result<Vec<Vec<u8>>, SignError> {
    let mut parts: Vec<Vec<u8>> = signer_kids.iter().map(|t| t.raw.to_vec()).collect();
    let mut attrs = Vec::new();
    if let Some(last) = signer_kids.last()
        && last.tag == tag::ctx(1)
    {
        parts.pop();
        for a in last.children()? {
            let is_ts = a.children()?.first().and_then(|o| o.oid().ok()).as_deref() == Some(TIMESTAMP_TOKEN);
            if !is_ts {
                attrs.push(a.raw.to_vec());
            }
        }
    }
    attrs.push(token_attr);
    let attr_refs: Vec<&[u8]> = attrs.iter().map(Vec::as_slice).collect();
    let mut unsigned = der::set_of(&attr_refs);
    if let Some(first) = unsigned.first_mut() {
        *first = tag::ctx(1);
    }
    parts.push(unsigned);
    Ok(parts)
}

/// Attach an RFC 3161 `signatureTimeStampToken` unsigned attribute to a detached CMS object.
/// The signed attributes and signature value are preserved byte-for-byte.
pub fn attach_timestamp_token(cms: &[u8], token: &[u8]) -> Result<Vec<u8>, SignError> {
    let (content_info, _) = Tlv::parse(cms)?;
    let ci = content_info.expect(tag::SEQUENCE, "ContentInfo")?.children()?;
    let [content_type, wrapped] = ci.as_slice() else { return Err(bad("ContentInfo")) };
    if content_type.oid()? != SIGNED_DATA {
        return Err(bad("not SignedData"));
    }
    let signed_data = wrapped.expect(tag::ctx(0), "content")?.inner()?;
    let mut sd = signed_data.children()?;
    // signerInfos is the last field of SignedData (RFC 5652 §5.1); searching from the end
    // skips the SET OF digest algorithms.
    let signer_index = sd.iter().rposition(|t| t.tag == tag::SET).ok_or_else(|| bad("no signerInfos"))?;
    let signer_set = sd[signer_index];
    let signer = signer_set.children()?.first().copied().ok_or_else(|| bad("no signer"))?;
    let signer_kids = signer.children()?;
    if signer_kids.len() < 6 {
        return Err(bad("malformed signerInfo"));
    }
    let attr = der::seq(&[&der::oid(TIMESTAMP_TOKEN), &der::set_of(&[token])]);
    let signer_parts = merge_unsigned_attrs(&signer_kids, attr)?;
    let signer_refs: Vec<&[u8]> = signer_parts.iter().map(Vec::as_slice).collect();
    let new_signer = der::seq(&signer_refs);
    let new_signer_set = der::set_of(&[&new_signer]);
    sd[signer_index] = Tlv::parse_all(&new_signer_set)?;
    let sd_refs: Vec<&[u8]> = sd.iter().map(|t| t.raw).collect();
    let new_sd = der::seq(&sd_refs);
    let wrapped_new = der::explicit(0, &new_sd);
    Ok(der::seq(&[&der::oid(SIGNED_DATA), &wrapped_new]))
}
#[cfg(test)]
fn attribute(o: &str, value: &[u8]) -> Vec<u8> {
    der::seq(&[&der::oid(o), &der::set_of(&[value])])
}

/// A detached CAdES signature (PAdES B-B): signed attributes content-type, message-digest and
/// signing-certificate-v2 (no signing-time: PAdES takes the time from the signature
/// dictionary's `/M`). `chain` holds further certificates to embed (issuers).
pub fn sign_detached(
    key: &PrivateKey,
    cert: &Certificate,
    chain: &[Certificate],
    alg: DigestAlg,
    content_digest: &[u8],
) -> Result<Vec<u8>, SignError> {
    build(SignedDataInput { key, cert, chain, alg, content_type: DATA, content: None, content_digest })
}

/// A CMS SignedData that encapsulates `content` under `content_type` (an RFC 3161 token wraps
/// its TSTInfo this way).
pub fn sign_encapsulated(
    key: &PrivateKey,
    cert: &Certificate,
    chain: &[Certificate],
    alg: DigestAlg,
    content_type: &str,
    content: &[u8],
) -> Result<Vec<u8>, SignError> {
    let content_digest = alg.digest(&[content]);
    build(SignedDataInput { key, cert, chain, alg, content_type, content: Some(content), content_digest: &content_digest })
}

/// The values needed to assemble a CMS SignedData object.
struct SignedDataInput<'a> {
    key: &'a PrivateKey,
    cert: &'a Certificate,
    chain: &'a [Certificate],
    alg: DigestAlg,
    content_type: &'a str,
    content: Option<&'a [u8]>,
    content_digest: &'a [u8],
}

fn build(input: SignedDataInput<'_>) -> Result<Vec<u8>, SignError> {
    use craft_pkcs7::cms::{SigningCertificate, SigningInput};
    let SignedDataInput { key, cert, chain, alg, content_type, content, content_digest } = input;
    let chain: Vec<&[u8]> = chain.iter().map(|c| c.raw.as_slice()).collect();
    // Keep the app's platform/keychain provider and error intact. Only the public certificate
    // material and exact signed-attribute bytes cross the shared writer boundary.
    craft_pkcs7::cms::sign_with(
        SigningInput {
            cert: SigningCertificate { der: &cert.raw, issuer_der: &cert.issuer.raw, serial: &cert.serial },
            chain: &chain,
            alg: crate::keys::shared_digest(alg),
            content_type,
            content,
            content_digest,
            signature_algorithm: &key.signature_algorithm(alg),
        },
        |attrs| key.sign(alg, attrs),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_signer_receives_legacy_attributes_once_and_preserves_error() -> Result<(), Box<dyn std::error::Error>> {
        use crate::keys::ExternalKey;
        use crate::x509::Name;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct Provider {
            expected: Vec<u8>,
            calls: AtomicUsize,
        }
        impl ExternalKey for Provider {
            fn sign(&self, alg: DigestAlg, msg: &[u8]) -> Result<Vec<u8>, SignError> {
                assert_eq!(alg, DigestAlg::Sha256);
                assert_eq!(msg, self.expected);
                self.calls.fetch_add(1, Ordering::SeqCst);
                Err(SignError::Crypto("provider declined".into()))
            }
        }
        let software = PrivateKey::generate_p256()?;
        let name = Name::build("External signer", "", "", "", "");
        let from = Time { year: 2026, month: 1, day: 1, hour: 0, minute: 0, second: 0 };
        let cert = Certificate::self_signed(&name, &software, from, 1, &[1])?;
        let alg = DigestAlg::Sha256;
        let content = b"detached or encapsulated";
        let digest = alg.digest(&[content]);
        // Pin the former app writer's signed-attribute construction independently of the
        // shared helper. Both entry points must send these exact bytes, not a double hash.
        let hash = alg.digest(&[&cert.raw]);
        let names = der::seq(&[&der::explicit(4, &cert.issuer.raw)]);
        let serial = der::tlv(tag::INTEGER, &cert.serial);
        let ess = der::seq(&[&der::seq(&[&der::seq(&[&der::octets(&hash), &der::seq(&[&names, &serial])])])]);
        let expected = der::set_of(&[
            &attribute(CONTENT_TYPE, &der::oid(DATA)),
            &attribute(MESSAGE_DIGEST, &der::octets(&digest)),
            &attribute(SIGNING_CERT_V2, &ess),
        ]);
        let provider = Arc::new(Provider { expected, calls: AtomicUsize::new(0) });
        let external = PrivateKey::external(cert.public_key.clone(), provider.clone());
        for result in [sign_detached(&external, &cert, &[], alg, &digest), sign_encapsulated(&external, &cert, &[], alg, DATA, content)] {
            assert!(matches!(result, Err(SignError::Crypto(message)) if message == "provider declined"));
        }
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2, "exactly once per request, no retries");
        Ok(())
    }

    /// From review: a signing-certificate attribute's issuer is prepared for comparing once, not
    /// once for every carried certificate the SID matches. Many copies of the signer's
    /// certificate and an issuer of many RDNs that names none of them read fewer RDNs than copies
    /// times the issuer's RDNs. Counted, not timed.
    #[test]
    fn a_signing_certificate_issuer_is_prepared_once_for_every_candidate() -> Result<(), Box<dyn std::error::Error>> {
        use crate::x509::{Name, RDNS_PREPARED};
        const COPIES: usize = 50;
        const ISSUER_RDNS: usize = 200;
        let key = PrivateKey::generate_p256()?;
        let from = Time { year: 2026, month: 1, day: 1, hour: 0, minute: 0, second: 0 };
        let cert = Certificate::self_signed(&Name::build("Signer", "", "", "", ""), &key, from, 1, &[1])?;
        let digest = DigestAlg::Sha256.digest(&[b"signed".as_slice()]);
        let mut sd = SignedData::parse(&sign_detached(&key, &cert, &[], DigestAlg::Sha256, &digest)?)?;
        // An issuer of many RDNs that is not the certificate's, with the certificate's hash and serial.
        let rdn = der::set_of(&[&der::seq(&[&der::oid("2.5.4.3"), &der::utf8("x")])]);
        let issuer = der::seq(&vec![rdn.as_slice(); ISSUER_RDNS]);
        let names = der::seq(&[&der::explicit(4, &issuer)]);
        let id = der::seq(&[&der::octets(&DigestAlg::Sha256.digest(&[&cert.raw])), &der::seq(&[&names, &der::tlv(tag::INTEGER, &cert.serial)])]);
        let ess = der::seq(&[&der::seq(&[&id])]);
        sd.signer.signing_certificate = vec![parse_ess_cert_id(&Tlv::parse_all(&ess)?, true)?];
        sd.certificates = vec![cert.clone(); COPIES];
        RDNS_PREPARED.with(|n| n.set(0));
        let chosen = sd.signer_certificate();
        let read = RDNS_PREPARED.with(std::cell::Cell::get);
        assert!(chosen.is_some_and(|c| !sd.signed_attrs_name(c)), "no copy is the one named");
        assert!(read < COPIES * ISSUER_RDNS, "{read} RDNs read for {COPIES} candidates and an issuer of {ISSUER_RDNS}");
        Ok(())
    }

    #[test]
    fn strip_removes_multiple_leading_zero_bytes() {
        assert_eq!(strip(&[0, 0, 0, 0x42]), &[0x42]);
        assert_eq!(strip(&[0, 0, 0]), &[0]);
    }

    #[test]
    fn parse_signer_handles_constructed_key_id_and_rejects_invalid_sid_tags() {
        let alg = DigestAlg::Sha256.algorithm();
        let sig_alg = der::seq(&[&der::oid("1.2.840.113549.1.1.11")]);
        let sig = der::octets(&[1, 2, 3, 4]);

        // Constructed [0] wrapping an OCTET STRING key identifier.
        let sid_explicit = der::explicit(0, &der::octets(&[0xAA, 0xBB, 0xCC]));
        let si_explicit = der::seq(&[&der::int(3), &sid_explicit, &alg, &sig_alg, &sig]);
        let parsed = parse_signer(&Tlv::parse_all(&si_explicit).expect("valid DER")).expect("explicit [0] KeyId should parse");
        assert_eq!(parsed.sid, SignerId::KeyId(vec![0xAA, 0xBB, 0xCC]));

        // Invalid sid tag (OCTET STRING instead of SEQUENCE or [0]).
        let bad_sid = der::octets(&[0xAA]);
        let si_bad = der::seq(&[&der::int(1), &bad_sid, &alg, &sig_alg, &sig]);
        assert!(parse_signer(&Tlv::parse_all(&si_bad).expect("valid DER")).is_err());

        // IssuerAndSerialNumber with non-INTEGER serial.
        let bad_ias = der::seq(&[&der::seq(&[]), &der::octets(&[1])]);
        let si_bad_ias = der::seq(&[&der::int(1), &bad_ias, &alg, &sig_alg, &sig]);
        assert!(parse_signer(&Tlv::parse_all(&si_bad_ias).expect("valid DER")).is_err());
    }

    #[test]
    fn attach_timestamp_token_merges_into_single_unsigned_attrs_set() {
        let issuer = der::seq(&[]);
        let sid = der::seq(&[&issuer, &der::int(1)]);
        let alg = DigestAlg::Sha256.algorithm();
        let sig_alg = der::seq(&[&der::oid("1.2.840.113549.1.1.11")]);
        let signed_attrs = der::tlv(tag::ctx(0), &attribute(CONTENT_TYPE, &der::oid(DATA)));
        let sig = der::octets(&[0x11, 0x22]);
        let other_attr = attribute("1.2.3.4", &der::octets(&[0x99]));
        let existing_unsigned = der::tlv(tag::ctx(1), &other_attr);
        let signer = der::seq(&[&der::int(1), &sid, &alg, &signed_attrs, &sig_alg, &sig, &existing_unsigned]);
        let encap = der::seq(&[&der::oid(DATA)]);
        let sd = der::seq(&[&der::int(1), &der::set_of(&[&alg]), &encap, &der::set_of(&[&signer])]);
        let cms = der::seq(&[&der::oid(SIGNED_DATA), &der::explicit(0, &sd)]);

        let tok1 = der::seq(&[&der::oid(SIGNED_DATA), &der::explicit(0, &der::seq(&[]))]);
        let tok2 = der::seq(&[&der::oid(SIGNED_DATA), &der::explicit(0, &der::seq(&[&der::int(1)]))]);

        let with_tok1 = attach_timestamp_token(&cms, &tok1).expect("first attach");
        let with_tok2 = attach_timestamp_token(&with_tok1, &tok2).expect("second attach replaces token in single [1]");

        // Inspect raw SignerInfo children: must have exactly one [1] unsignedAttrs element.
        let (ci, _) = Tlv::parse(&with_tok2).expect("valid cms");
        let sd_children = ci.children().expect("ci")[1].inner().expect("sd").children().expect("sd kids");
        let si_tlv = sd_children.last().expect("signerInfos").children().expect("set")[0];
        let si_kids = si_tlv.children().expect("si kids");
        let unsigned_fields: Vec<_> = si_kids.iter().filter(|t| t.tag == tag::ctx(1)).collect();
        assert_eq!(unsigned_fields.len(), 1, "SignerInfo must contain at most one [1] unsignedAttrs field");
        assert_eq!(unsigned_fields[0].children().expect("attrs").len(), 2, "other unsigned attr preserved alongside replaced timestamp token");

        let parsed = SignedData::parse(&with_tok2).expect("parsed SignedData");
        assert!(parsed.signer.timestamp);
        assert_eq!(parsed.signer.timestamp_token.as_deref(), Some(tok2.as_slice()));
    }

    #[test]
    fn build_preserves_high_bit_certificate_serial_verbatim_in_sid_and_ess() -> Result<(), Box<dyn std::error::Error>> {
        use crate::der::Time;
        use crate::x509::Name;

        let key = PrivateKey::generate_p256()?;
        let name = Name::build("High-Bit Serial Signer", "", "", "", "");
        let from = Time { year: 2026, month: 1, day: 1, hour: 0, minute: 0, second: 0 };
        let mut cert = Certificate::self_signed(&name, &key, from, 1, &[1])?;
        let neg_serial = vec![0xEA, 0xE4, 0x80, 0x7F, 0xC7, 0x49, 0x4C, 0x35, 0x8D, 0x58];
        cert.serial = neg_serial.clone();

        let digest = DigestAlg::Sha256.digest(&[b"hello"]);
        let cms_bytes = sign_detached(&key, &cert, &[], DigestAlg::Sha256, &digest)?;
        let parsed = SignedData::parse(&cms_bytes)?;
        assert_eq!(parsed.signer.sid, SignerId::IssuerSerial { issuer: cert.issuer.raw.clone(), serial: neg_serial.clone() });
        assert!(parsed.verify_signature(&cert, &digest)?);

        let expected_tlv = der::tlv(tag::INTEGER, &neg_serial);
        let padded_tlv = der::uint(&neg_serial);
        let signed_attrs = parsed.signer.signed_attrs.as_deref().ok_or("missing signed_attrs")?;
        assert!(
            signed_attrs.windows(expected_tlv.len()).any(|w| w == expected_tlv.as_slice()),
            "ESSCertIDv2 must encode the certificate serial verbatim"
        );
        assert!(
            !signed_attrs.windows(padded_tlv.len()).any(|w| w == padded_tlv.as_slice()),
            "ESSCertIDv2 must not prepend a leading 0x00 to a high-bit certificate serial"
        );
        Ok(())
    }
}
