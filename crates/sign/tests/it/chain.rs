//! Chain building: which certificates may vouch for which (RFC 5280 §6.1, the parts that matter
//! for trust). Certificates are issued in-process with chosen extensions, so every refusal is
//! tested on its own.

use std::sync::Arc;

use pdfcraft_cos::Document;
use pdfcraft_sign::cms::EssCertId;
use pdfcraft_sign::der::{self, Time, tag};
use pdfcraft_sign::keys::DigestAlg;
use pdfcraft_sign::pkcs12::DigitalId;
use pdfcraft_sign::timestamp::{TimestampIssuance, TimestampQuery, TimestampSigner, parse_token, respond};
use pdfcraft_sign::x509::{Certificate, Name, build_chain, build_chain_noted};
use pdfcraft_sign::{PrivateKey, SignOptions, Status, TrustStore, signatures};

fn time(year: u32) -> Time {
    Time { year, month: 6, day: 1, hour: 12, minute: 0, second: 0 }
}

fn ext(oid: &str, value: &[u8]) -> Vec<u8> {
    der::seq(&[&der::oid(oid), &der::boolean(true), &der::octets(value)])
}

/// basicConstraints: `cA` (omitted when false, as DER does) and an optional `pathLenConstraint`.
fn basic_constraints(ca: bool, path_len: Option<u64>) -> Vec<u8> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    if ca {
        parts.push(der::boolean(true));
    }
    if let Some(n) = path_len {
        parts.push(der::int(n));
    }
    let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    ext("2.5.29.19", &der::seq(&refs))
}

const DIGITAL_SIGNATURE: u8 = 0x80;
const KEY_CERT_SIGN: u8 = 0x04;

fn key_usage(bits: u8) -> Vec<u8> {
    ext("2.5.29.15", &der::tlv(tag::BIT_STRING, &[1, bits]))
}

struct Party {
    name: Name,
    key: PrivateKey,
    cert: Certificate,
}

/// A certificate for a fresh key, signed by `issuer` (or by itself).
fn issue(cn: &str, issuer: Option<&Party>, valid: (u32, u32), extensions: &[Vec<u8>]) -> Party {
    issue_for(PrivateKey::generate_p256().unwrap(), cn, issuer, valid, extensions)
}

/// A certificate for `key`, signed by `issuer` (or by itself).
fn issue_for(key: PrivateKey, cn: &str, issuer: Option<&Party>, valid: (u32, u32), extensions: &[Vec<u8>]) -> Party {
    let name = Name::build(cn, "", "Chain Tests", "", "US");
    let signer = issuer.map_or(&key, |i| &i.key);
    let issuer_name = issuer.map_or(&name, |i| &i.name);
    let alg = signer.preferred_digest();
    let sig_alg = signer.signature_algorithm(alg);
    let exts: Vec<&[u8]> = extensions.iter().map(Vec::as_slice).collect();
    let mut fields: Vec<Vec<u8>> = Vec::new();
    // v3 when there are extensions; with none, a v1 certificate (no version field), as old roots.
    if !exts.is_empty() {
        fields.push(der::explicit(0, &der::int(2)));
    }
    fields.extend([
        der::uint(&[1 + cn.len() as u8]),
        sig_alg.clone(),
        issuer_name.raw.clone(),
        der::seq(&[&time(valid.0).encode(), &time(valid.1).encode()]),
        name.raw.clone(),
        key.public_key().spki(),
    ]);
    if !exts.is_empty() {
        fields.push(der::explicit(3, &der::seq(&exts)));
    }
    let refs: Vec<&[u8]> = fields.iter().map(Vec::as_slice).collect();
    let tbs = der::seq(&refs);
    let signature = signer.sign(alg, &tbs).unwrap();
    let cert = Certificate::parse(&der::seq(&[&tbs, &sig_alg, &der::bit_string(&signature)])).unwrap();
    Party { name, key, cert }
}

const FOREVER: (u32, u32) = (2020, 2040);

fn root() -> Party {
    issue("Test Root", None, FOREVER, &[basic_constraints(true, None), key_usage(KEY_CERT_SIGN)])
}

fn ca(cn: &str, under: &Party, path_len: Option<u64>) -> Party {
    issue(cn, Some(under), FOREVER, &[basic_constraints(true, path_len), key_usage(KEY_CERT_SIGN)])
}

fn end_entity(cn: &str, under: &Party) -> Party {
    issue(cn, Some(under), FOREVER, &[basic_constraints(false, None), key_usage(DIGITAL_SIGNATURE)])
}

fn names(chain: &[&Certificate]) -> Vec<String> {
    chain.iter().map(|c| c.subject.common_name().unwrap_or_default().to_string()).collect()
}

#[test]
fn a_proper_chain_is_built() {
    let r = root();
    let i = ca("Intermediate", &r, None);
    let l = end_entity("Leaf", &i);
    let pool = [i.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&l.cert, &pool, None)), ["Leaf", "Intermediate", "Test Root"]);
    assert_eq!(names(&build_chain(&l.cert, &pool, Some(time(2026)))), ["Leaf", "Intermediate", "Test Root"]);
}

#[test]
fn an_end_entity_certificate_cannot_issue() {
    let r = root();
    let e = end_entity("Ordinary Subscriber", &r);
    // A certificate its holder made with the end-entity key.
    let forged = end_entity("Bank AG", &e);
    let pool = [e.cert.clone(), r.cert.clone()];
    let (chain, why) = build_chain_noted(&forged.cert, &pool, None);
    assert_eq!(names(&chain), ["Bank AG"], "the subscriber certificate does not vouch for what it signed");
    assert!(why.is_some_and(|w| w.message.contains("not a CA")), "the reason is reported");
    // Neither does one without basicConstraints (not a v1 root: it has an issuer).
    let plain = issue("No Constraints", Some(&r), FOREVER, &[]);
    let under_plain = end_entity("Under Plain", &plain);
    let pool = [plain.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&under_plain.cert, &pool, None)), ["Under Plain"]);
    // CA:TRUE does not help when keyUsage leaves out keyCertSign…
    let signing_only = issue("Signing Only CA", Some(&r), FOREVER, &[basic_constraints(true, None), key_usage(DIGITAL_SIGNATURE)]);
    let below = end_entity("Below Signing Only", &signing_only);
    let pool = [signing_only.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&below.cert, &pool, None)), ["Below Signing Only"]);
    // …and a CA with no keyUsage at all is fine.
    let any_usage = issue("Any Usage CA", Some(&r), FOREVER, &[basic_constraints(true, None)]);
    let below = end_entity("Below Any Usage", &any_usage);
    let pool = [any_usage.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&below.cert, &pool, None)), ["Below Any Usage", "Any Usage CA", "Test Root"]);
}

#[test]
fn a_path_length_constraint_limits_the_cas_below() {
    let r = root();
    let i1 = ca("Constrained", &r, Some(0));
    let i2 = ca("Sub CA", &i1, None);
    let l = end_entity("Leaf", &i2);
    let pool = [i1.cert.clone(), i2.cert.clone(), r.cert.clone()];
    // pathLen 0: no CA may follow it, so Sub CA's issuer is refused and the chain stops there.
    assert_eq!(names(&build_chain(&l.cert, &pool, None)), ["Leaf", "Sub CA"]);
    // pathLen 0 directly above the leaf is fine, and pathLen 1 allows one CA below.
    let direct = end_entity("Direct Leaf", &i1);
    assert_eq!(names(&build_chain(&direct.cert, &pool, None)), ["Direct Leaf", "Constrained", "Test Root"]);
    let i1 = ca("Constrained 1", &r, Some(1));
    let i2 = ca("Sub CA 1", &i1, None);
    let l = end_entity("Leaf 1", &i2);
    let pool = [i1.cert.clone(), i2.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&l.cert, &pool, None)), ["Leaf 1", "Sub CA 1", "Constrained 1", "Test Root"]);
}

#[test]
fn issuers_must_have_been_valid_when_it_matters() {
    let r = root();
    let old = issue("Short Lived CA", Some(&r), (2020, 2022), &[basic_constraints(true, None), key_usage(KEY_CERT_SIGN)]);
    let l = end_entity("Leaf", &old);
    let pool = [old.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&l.cert, &pool, Some(time(2021)))), ["Leaf", "Short Lived CA", "Test Root"]);
    let (chain, why) = build_chain_noted(&l.cert, &pool, Some(time(2023)));
    assert_eq!(names(&chain), ["Leaf"], "expired by then");
    assert!(why.is_some_and(|w| w.message.contains("not valid")));
    assert_eq!(names(&build_chain(&l.cert, &pool, Some(time(2019)))), ["Leaf"], "not yet valid");
    // With no time to judge by, nothing is refused on validity.
    assert_eq!(names(&build_chain(&l.cert, &pool, None)).len(), 3);
}

#[test]
fn an_old_v1_self_signed_root_without_constraints_still_anchors() {
    // No extensions at all: basicConstraints absent, as in v1 roots.
    let r = issue("Old V1 Root", None, FOREVER, &[]);
    assert!(r.cert.is_self_signed() && !r.cert.has_basic_constraints && r.cert.may_issue());
    let i = ca("Under V1", &r, None);
    let l = end_entity("Leaf", &i);
    let pool = [i.cert.clone(), r.cert.clone()];
    assert_eq!(names(&build_chain(&l.cert, &pool, None)), ["Leaf", "Under V1", "Old V1 Root"]);
    // A self-signed certificate that says CA:FALSE is not a root that can issue.
    let not_a_ca = issue("Self Signed Leaf", None, FOREVER, &[basic_constraints(false, None)]);
    assert!(!not_a_ca.cert.may_issue());
}

fn fixture() -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/openssl-signed.pdf", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Sign a small PDF with `leaf`, embedding `embedded`, and validate it trusting only `anchor`.
fn verdict(leaf: Party, embedded: Vec<Certificate>, anchor: &Certificate) -> (Status, Vec<String>) {
    let id = DigitalId { key: leaf.key, certificate: leaf.cert, chain: embedded, friendly_name: None };
    let doc = Document::open(Arc::new(fixture())).unwrap();
    let opts = SignOptions { page: 0, rect: None, date: "D:20260601120000Z".into(), ..SignOptions::default() };
    let signed = pdfcraft_sign::sign(&doc, &id, &opts).unwrap();
    let trust = TrustStore { certs: vec![anchor.clone()], ..TrustStore::default() };
    let s = signatures(&Document::open(Arc::new(signed.clone())).unwrap(), &signed, &trust).into_iter().rfind(|s| s.signed).unwrap();
    // The details as they read in English; what an interface says in another language is checked in
    // `tests/it/pdf.rs`.
    (s.status, s.details.iter().map(|d| d.message.clone()).collect())
}

#[test]
fn a_signature_chaining_through_an_ordinary_certificate_is_not_trusted() {
    let r = root();
    // The root vouches for a CA, which vouches for the signer: valid.
    let i = ca("Issuing CA", &r, None);
    let l = end_entity("Honest Signer", &i);
    let (status, details) = verdict(l, vec![i.cert.clone()], &r.cert);
    assert_eq!(status, Status::Valid, "{details:?}");
    // The root vouched for an ordinary subscriber, who signed the "signer" certificate with the
    // subscriber's own key and embedded it: the root must not vouch for that.
    let subscriber = end_entity("Ordinary Subscriber", &r);
    let forged = end_entity("Forged Identity", &subscriber);
    let (status, details) = verdict(forged, vec![subscriber.cert.clone()], &r.cert);
    assert_eq!(status, Status::Unknown, "{details:?}");
    assert!(details.iter().any(|d| d.contains("not a CA")), "{details:?}");
}

#[test]
fn a_v3_self_signed_certificate_without_constraints_is_not_a_root_that_issues() {
    // A self-signed v3 ID with no basicConstraints and no key usage (only a key identifier): it
    // may sign documents, but it may not vouch for anyone else.
    let id = issue("Self Signed V3 ID", None, FOREVER, &[ext("2.5.29.14", &der::octets(&[1, 2, 3, 4]))]);
    assert!(id.cert.is_self_signed() && !id.cert.has_basic_constraints && id.cert.version == 2);
    assert!(!id.cert.may_issue());
    let l = end_entity("Leaf", &id);
    assert_eq!(names(&build_chain(&l.cert, std::slice::from_ref(&id.cert), None)), ["Leaf"]);
}

const KEY_ENCIPHERMENT: u8 = 0x20;
const SERVER_AUTH: &str = "1.3.6.1.5.5.7.3.1";

fn extended_key_usage(oids: &[&str]) -> Vec<u8> {
    let encoded: Vec<Vec<u8>> = oids.iter().map(|o| der::oid(o)).collect();
    let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
    der::seq(&[&der::oid("2.5.29.37"), &der::octets(&der::seq(&refs))])
}

fn signer_with(cn: &str, under: &Party, extensions: &[Vec<u8>]) -> Party {
    let mut all = vec![basic_constraints(false, None)];
    all.extend_from_slice(extensions);
    issue(cn, Some(under), FOREVER, &all)
}

#[test]
fn the_signer_certificate_must_allow_document_signing() {
    let r = root();
    let problem = |exts: &[Vec<u8>]| signer_with("Signer", &r, exts).cert.signing_problem();
    // Key usage without digitalSignature or nonRepudiation.
    assert!(problem(&[key_usage(KEY_CERT_SIGN)]).is_some_and(|w| w.message.contains("key usage")));
    assert!(problem(&[key_usage(KEY_ENCIPHERMENT)]).is_some());
    assert!(problem(&[key_usage(DIGITAL_SIGNATURE)]).is_none());
    // nonRepudiation alone is enough.
    assert!(problem(&[key_usage(0x40)]).is_none());
    // Extended key usage without a document-signing purpose.
    assert!(problem(&[extended_key_usage(&[SERVER_AUTH])]).is_some_and(|w| w.message.contains("extended key usage")));
    for ok in ["2.5.29.37.0", "1.3.6.1.5.5.7.3.4", "1.3.6.1.5.5.7.3.36", "1.2.840.113583.1.1.5", "1.3.6.1.4.1.311.10.3.12"] {
        assert!(problem(&[extended_key_usage(&[SERVER_AUTH, ok])]).is_none(), "{ok}");
    }
    // An unknown critical extension refuses; the same extension non-critical does not.
    let unknown = "1.2.3.4.5.6";
    assert!(problem(&[ext(unknown, &der::octets(&[0]))]).is_some_and(|w| w.message.contains(unknown)));
    assert!(problem(&[der::seq(&[&der::oid(unknown), &der::octets(&der::octets(&[0]))])]).is_none());
    // Critical extensions PdfCraft knows, or may accept as they are, don't refuse.
    assert!(problem(&[ext("2.5.29.32", &der::seq(&[]))]).is_none());
    // No extensions at all, and the digital IDs PdfCraft creates, may sign.
    assert!(issue("Plain", Some(&r), FOREVER, &[]).cert.signing_problem().is_none());
    let key = PrivateKey::generate_p256().unwrap();
    let name = Name::build("Own ID", "", "", "", "US");
    assert!(Certificate::self_signed(&name, &key, time(2026), 5, &[1]).unwrap().signing_problem().is_none());
}

#[test]
fn a_trusted_signer_whose_certificate_may_not_sign_is_not_valid() {
    let r = root();
    let (status, details) =
        verdict(signer_with("TLS Server", &r, &[key_usage(DIGITAL_SIGNATURE), extended_key_usage(&[SERVER_AUTH])]), vec![], &r.cert);
    assert_eq!(status, Status::Unknown, "{details:?}");
    assert!(details.iter().any(|d| d.contains("not issued for signing documents")), "{details:?}");
    let (status, details) = verdict(signer_with("Encryption Only", &r, &[key_usage(KEY_ENCIPHERMENT)]), vec![], &r.cert);
    assert_eq!(status, Status::Unknown, "{details:?}");
    assert!(details.iter().any(|d| d.contains("does not allow digital signatures")), "{details:?}");
    let (status, details) = verdict(signer_with("Document Signer", &r, &[key_usage(DIGITAL_SIGNATURE)]), vec![], &r.cert);
    assert_eq!(status, Status::Valid, "{details:?}");
}

#[test]
fn a_smart_cards_certificates_that_may_not_sign_say_why_in_id_lists() {
    // A DoD CAC's four certificates, all under the same name; only the signing one may sign.
    let r = root();
    let clause = |exts: &[Vec<u8>]| signer_with("DOE.JANE.1234567890", &r, exts).cert.signing_problem_clause();
    let encryption = clause(&[key_usage(KEY_ENCIPHERMENT), extended_key_usage(&["1.3.6.1.5.5.7.3.4"])]);
    assert_eq!(encryption.as_deref(), Some("it does not allow digital signatures (its key usage has neither digital signature nor non-repudiation)"));
    let logon = clause(&[key_usage(DIGITAL_SIGNATURE), extended_key_usage(&["1.3.6.1.4.1.311.20.2.2", "1.3.6.1.5.5.7.3.2"])]);
    assert_eq!(logon.as_deref(), Some("it is not issued for signing documents (its extended key usage has no document-signing purpose)"));
    let card_auth = clause(&[key_usage(DIGITAL_SIGNATURE), extended_key_usage(&["2.16.840.1.101.3.6.8"])]);
    assert_eq!(card_auth, logon);
    let signing = clause(&[key_usage(DIGITAL_SIGNATURE | 0x40), extended_key_usage(&["1.3.6.1.5.5.7.3.4", "1.3.6.1.4.1.311.10.3.12"])]);
    assert_eq!(signing, None);
}

#[test]
fn unreadable_constraint_extensions_fail_closed() {
    // keyUsage present but not a BIT STRING: no usage at all, so no keyCertSign.
    let bad_usage = ext("2.5.29.15", &[0xff, 0x00]);
    let c = issue("Bad Usage CA", Some(&root()), FOREVER, &[basic_constraints(true, None), bad_usage]);
    assert_eq!(c.cert.key_usage, Some(0));
    assert!(!c.cert.may_issue());
    // pathLenConstraint present but negative: no CA may follow, not any number.
    let negative = ext("2.5.29.19", &der::seq(&[&der::boolean(true), &der::tlv(tag::INTEGER, &[0xff])]));
    let c = issue("Negative PathLen CA", Some(&root()), FOREVER, &[negative]);
    assert!(c.cert.is_ca);
    assert_eq!(c.cert.path_len, Some(0));
    // basicConstraints present but unparsable: present, not a CA, so not an "old v1 root".
    let garbage = ext("2.5.29.19", &[0x30, 0x05, 0x01]);
    let c = issue("Garbled Constraints", None, FOREVER, &[garbage]);
    assert!(c.cert.has_basic_constraints && !c.cert.is_ca && !c.cert.may_issue());
}

#[test]
fn an_unreadable_extended_key_usage_allows_no_purpose() {
    // An extendedKeyUsage that is present restricts the key even when it doesn't parse (#1807):
    // truncated, critical or not; a SET instead of a SEQUENCE; or a member that isn't an OID.
    // Each would otherwise read as "no restriction", or as only its readable members.
    let r = root();
    let any = der::oid("2.5.29.37.0");
    let truncated = [0x30, 0x05, 0x06];
    let malformed = [
        ext("2.5.29.37", &truncated),
        der::seq(&[&der::oid("2.5.29.37"), &der::octets(&truncated)]),
        ext("2.5.29.37", &der::tlv(tag::SET, &any)),
        ext("2.5.29.37", &der::seq(&[&der::int(1), &any])),
    ];
    for (i, eku) in malformed.into_iter().enumerate() {
        let signer = signer_with("Malformed EKU", &r, &[key_usage(DIGITAL_SIGNATURE), eku]);
        assert_eq!(signer.cert.extended_key_usage.as_deref(), Some(&[][..]), "case {i}");
        let (status, details) = verdict(signer, vec![], &r.cert);
        assert_eq!(status, Status::Unknown, "case {i}: {details:?}");
        assert!(details.iter().any(|d| d.contains("not issued for signing documents")), "case {i}: {details:?}");
    }
    // The same document-signing purpose, well formed, may sign.
    let (status, details) =
        verdict(signer_with("Good EKU", &r, &[key_usage(DIGITAL_SIGNATURE), extended_key_usage(&["2.5.29.37.0"])]), vec![], &r.cert);
    assert_eq!(status, Status::Valid, "{details:?}");
}

/// A CA certificate with a critical extension PdfCraft does not enforce (here name constraints)
/// vouches for nothing: what that extension limits would go unchecked. A self-signed root's
/// extensions are the trust store's business, so such a root still anchors.
#[test]
fn an_issuer_with_an_unprocessed_critical_extension_does_not_vouch() {
    let name_constraints = ext("2.5.29.30", &der::seq(&[]));
    let r = root();
    let constrained =
        issue("Name Constrained CA", Some(&r), FOREVER, &[basic_constraints(true, None), key_usage(KEY_CERT_SIGN), name_constraints.clone()]);
    let l = end_entity("Outside Its Names", &constrained);
    let pool = [constrained.cert.clone(), r.cert.clone()];
    let (chain, why) = build_chain_noted(&l.cert, &pool, None);
    assert_eq!(names(&chain), ["Outside Its Names"]);
    assert!(why.is_some_and(|w| w.message.contains("critical extensions")), "the reason is reported");
    let constrained_root =
        issue("Name Constrained Root", None, FOREVER, &[basic_constraints(true, None), key_usage(KEY_CERT_SIGN), name_constraints]);
    let i = ca("Under Constrained Root", &constrained_root, None);
    let l = end_entity("Leaf", &i);
    let pool = [i.cert.clone(), constrained_root.cert.clone()];
    assert_eq!(names(&build_chain(&l.cert, &pool, None)), ["Leaf", "Under Constrained Root", "Name Constrained Root"]);
}

/// `cms` (a ContentInfo, possibly followed by padding) rewritten, without any private key, so its
/// SID names `cert` and it carries `carried`, in that order; the signed attributes and the
/// signature value stay as they were.
fn name_another_signer(cms: &[u8], cert: &Certificate, carried: &[&Certificate]) -> Vec<u8> {
    let (ci, _) = der::Tlv::parse(cms).unwrap();
    let ci = ci.children().unwrap();
    let sd = ci[1].inner().unwrap().children().unwrap();
    let [version, digests, encap, _certs, signers] = sd.as_slice() else { panic!("SignedData with certificates") };
    let signer = signers.children().unwrap()[0].children().unwrap();
    let sid = der::seq(&[&cert.issuer.raw, &der::uint(&cert.serial)]);
    let mut fields: Vec<&[u8]> = signer.iter().map(|t| t.raw).collect();
    fields[1] = &sid;
    let signer = der::seq(&fields);
    let carried: Vec<u8> = carried.iter().flat_map(|c| c.raw.iter().copied()).collect();
    let sd = der::seq(&[version.raw, digests.raw, encap.raw, &der::tlv(tag::ctx(0), &carried), &der::set_of(&[&signer])]);
    der::seq(&[ci[0].raw, &der::explicit(0, &sd)])
}

/// `pdf` with the CMS in its last signature's `/Contents` passed through `rewrite`. The new CMS is
/// padded to the old length, so no byte outside `/Contents` changes.
fn rewrite_contents(pdf: &[u8], rewrite: impl Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let at = pdf.windows(10).rposition(|w| w == b"/ByteRange").unwrap();
    let open = at + pdf[at..].iter().position(|&b| b == b'[').unwrap();
    let close = open + pdf[open..].iter().position(|&b| b == b']').unwrap();
    let range: Vec<usize> = std::str::from_utf8(&pdf[open + 1..close]).unwrap().split_whitespace().map(|n| n.parse().unwrap()).collect();
    // `<` hex `>` lies between the two ranges.
    let (from, to) = (range[0] + range[1] + 1, range[2] - 1);
    let hex = std::str::from_utf8(&pdf[from..to]).unwrap();
    let cms: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    let mut new_hex: String = rewrite(&cms).iter().map(|b| format!("{b:02X}")).collect();
    assert!(new_hex.len() <= to - from, "the rewritten CMS fits the placeholder");
    new_hex.extend(std::iter::repeat_n('0', to - from - new_hex.len()));
    let mut out = pdf.to_vec();
    out[from..to].copy_from_slice(new_hex.as_bytes());
    out
}

/// Two certificates the same CA issued for the same key under different names. The signed
/// attributes of a signature or a timestamp token name the one the signer chose; the other, put in
/// its place in the unsigned part of the CMS, must not take its name (#7926).
#[test]
fn another_certificate_for_the_same_key_does_not_take_the_signers_place() {
    let r = root();
    let exts = [basic_constraints(false, None), key_usage(DIGITAL_SIGNATURE)];
    let Party { key, cert: chosen, .. } = issue_for(PrivateKey::generate_p256().unwrap(), "Alice Personal", Some(&r), FOREVER, &exts);
    let Party { key, cert: other, .. } = issue_for(key, "Alice Director of Finance", Some(&r), FOREVER, &exts);
    // The same issuer and serial as the chosen one (the test CA numbers by name length), so the
    // SID matches both.
    let Party { key, cert: twin, .. } = issue_for(key, "Alice Director", Some(&r), FOREVER, &exts);
    assert_eq!(chosen.public_key, other.public_key);
    assert_eq!((&chosen.issuer, &chosen.serial), (&twin.issuer, &twin.serial));
    let id = DigitalId { key, certificate: chosen, chain: Vec::new(), friendly_name: None };

    let doc = Document::open(Arc::new(fixture())).unwrap();
    let opts = SignOptions { page: 0, rect: None, date: "D:20260601120000Z".into(), ..SignOptions::default() };
    let signed = pdfcraft_sign::sign(&doc, &id, &opts).unwrap();
    let trust = TrustStore { certs: vec![r.cert.clone()], ..TrustStore::default() };
    let check = |pdf: &[u8]| signatures(&Document::open(Arc::new(pdf.to_vec())).unwrap(), pdf, &trust).into_iter().rfind(|s| s.signed).unwrap();
    let control = check(&signed);
    assert_eq!(control.status, Status::Valid, "{:?}", control.details);
    let swapped = rewrite_contents(&signed, |cms| name_another_signer(cms, &other, &[&other]));
    assert_eq!(swapped.len(), signed.len());
    let s = check(&swapped);
    assert_ne!(s.status, Status::Valid, "{:?}", s.details);
    // Refused for naming another certificate, not for an unrelated fault in the rewritten CMS.
    assert!(s.details.iter().any(|d| d.message == "The signer's certificate is not the one the signature names."), "{:?}", s.details);
    assert!(!s.signer.unwrap_or_default().contains("Director"), "the other certificate's name is not shown as the signer's");
    // Two carried certificates the SID matches: the one the signed attributes name is the signer's,
    // wherever it is in the list.
    let both = rewrite_contents(&signed, |cms| name_another_signer(cms, &id.certificate, &[&twin, &id.certificate]));
    let s = check(&both);
    assert_eq!(s.status, Status::Valid, "{:?}", s.details);
    assert!(!s.signer.unwrap_or_default().contains("Director"), "the twin's name is not shown as the signer's");

    // A timestamp token names its authority's certificate the same way.
    let query = TimestampQuery::new(DigestAlg::Sha256, DigestAlg::Sha256.digest(&[b"stamped".as_slice()])).unwrap();
    let response = respond(
        TimestampSigner { key: &id.key, certificate: &id.certificate, chain: &[], digest: DigestAlg::Sha256 },
        TimestampIssuance { query: &query, policy: "1.2.3.4", generation_time: time(2026), serial: 1 },
    )
    .unwrap();
    let token = der::Tlv::parse_all(&response).unwrap().children().unwrap()[1].raw.to_vec();
    assert!(parse_token(&token).is_ok());
    let refused = parse_token(&name_another_signer(&token, &other, &[&other]));
    assert!(matches!(&refused, Err(pdfcraft_sign::SignError::Malformed(m)) if m.contains("the token's signed attributes name")), "{refused:?}");
    assert!(parse_token(&name_another_signer(&token, &id.certificate, &[&twin, &id.certificate])).is_ok());
}

/// The issuer a signing-certificate attribute gives is compared as a name (RFC 5280 §7.1), not as
/// bytes: written in the other string type or case it is still the certificate's issuer; with its
/// RDNs in another order it is another name.
#[test]
fn the_signing_certificate_attribute_gives_the_issuer_as_a_name() {
    let r = root();
    let cert = end_entity("Leaf", &r).cert;
    let named_by = |rdns: &[&[u8]]| EssCertId {
        digest: DigestAlg::Sha256,
        hash: DigestAlg::Sha256.digest(&[cert.raw.as_slice()]),
        issuer: Some(der::seq(rdns).into()),
        serial: Some(cert.serial.clone()),
    };
    let rdn = |oid: &str, value: Vec<u8>| der::set_of(&[&der::seq(&[&der::oid(oid), &value])]);
    // The issuer has C as a PrintableString and O and CN as UTF8Strings.
    let c = rdn("2.5.4.6", der::utf8("us"));
    let o = rdn("2.5.4.10", der::printable("CHAIN  TESTS"));
    let cn = rdn("2.5.4.3", der::printable("test root"));
    assert_ne!(der::seq(&[&c, &o, &cn]), cert.issuer.raw);
    assert!(named_by(&[&c, &o, &cn]).names(&cert), "the same name in other string types and case");
    assert!(!named_by(&[&cn, &o, &c]).names(&cert), "the same RDNs in reverse order");
}

/// The issuer's text is compared after case folding, not lowercasing (review of #8044): a final ς
/// is the σ an uppercase Σ folds to, and ß is "ss". The dotless ı is not i, which folding keeps
/// apart.
#[test]
fn the_issuers_name_compares_after_case_folding() {
    let issued_by = |root_cn: &str, written_as: &str| {
        let r = issue(root_cn, None, FOREVER, &[basic_constraints(true, None), key_usage(KEY_CERT_SIGN)]);
        let cert = end_entity("Leaf", &r).cert;
        let rdn = |oid: &str, value: Vec<u8>| der::set_of(&[&der::seq(&[&der::oid(oid), &value])]);
        let issuer =
            der::seq(&[&rdn("2.5.4.6", der::printable("US")), &rdn("2.5.4.10", der::utf8("Chain Tests")), &rdn("2.5.4.3", der::utf8(written_as))]);
        EssCertId {
            digest: DigestAlg::Sha256,
            hash: DigestAlg::Sha256.digest(&[cert.raw.as_slice()]),
            issuer: Some(issuer.into()),
            serial: Some(cert.serial.clone()),
        }
        .names(&cert)
    };
    assert!(issued_by("ΟΔΟΣ Root", "οδοσ root"), "a final Σ and σ fold alike");
    assert!(issued_by("οδος Root", "ΟΔΟΣ ROOT"), "ς and Σ fold alike");
    assert!(issued_by("Straße Root", "STRASSE ROOT"), "ß folds to ss");
    assert!(!issued_by("Kırıkkale Root", "KIRIKKALE ROOT"), "the dotless ı is not i");
    assert!(!issued_by("Kırıkkale Root", "Kirikkale Root"), "the dotless ı is not i");
}

// ── delegated OCSP responders (RFC 6960 §4.2.2.2) ──────────────────────────────────────────────

use pdfcraft_sign::revocation::{CertificateList, OcspResponse, ResponderCrls, RevocationStatus};

fn day(month: u32) -> Time {
    Time { year: 2026, month, day: 1, hour: 12, minute: 0, second: 0 }
}

/// An OCSP response saying `cert` (issued by `issuer`) was revoked in May, current from
/// `produced` (its producedAt and thisUpdate) through July, signed by the delegated
/// `responder`, which is named by key hash and embedded.
fn delegated_ocsp(cert: &Certificate, issuer: &Party, responder: &Party, produced: Time) -> OcspResponse {
    let cert_id = der::seq(&[
        &DigestAlg::Sha1.algorithm(),
        &der::octets(&DigestAlg::Sha1.digest(&[&issuer.cert.subject.raw])),
        &der::octets(&DigestAlg::Sha1.digest(&[&issuer.cert.public_key.key_bits()])),
        &der::uint(&cert.serial),
    ]);
    let revoked = der::tlv(tag::ctx(1), &day(5).encode());
    let single = der::seq(&[&cert_id, &revoked, &produced.encode(), &der::tlv(tag::ctx(0), &day(7).encode())]);
    let by_key = der::tlv(tag::ctx(2), &der::octets(&DigestAlg::Sha1.digest(&[&responder.cert.public_key.key_bits()])));
    let tbs = der::seq(&[&by_key, &produced.encode(), &der::seq(&[&single])]);
    let alg = responder.key.signature_algorithm(DigestAlg::Sha256);
    let sig = responder.key.sign(DigestAlg::Sha256, &tbs).unwrap();
    let basic = der::seq(&[&tbs, &alg, &der::bit_string(&sig), &der::explicit(0, &der::seq(&[&responder.cert.raw]))]);
    let resp =
        der::seq(&[&der::tlv(tag::ENUMERATED, &[0]), &der::explicit(0, &der::seq(&[&der::oid("1.3.6.1.5.5.7.48.1.1"), &der::octets(&basic)]))]);
    OcspResponse::parse(&resp).unwrap()
}

/// A CRL from `issuer` revoking `serial` in May, current from June through July.
fn crl_revoking(issuer: &Party, serial: &[u8]) -> CertificateList {
    crl_revoking_in(issuer, serial, (day(6), day(7)))
}

/// A CRL from `issuer` revoking `serial` in May, current through the `window` given.
fn crl_revoking_in(issuer: &Party, serial: &[u8], window: (Time, Time)) -> CertificateList {
    let alg = issuer.key.signature_algorithm(DigestAlg::Sha256);
    let entries = der::seq(&[&der::seq(&[&der::uint(serial), &day(5).encode()])]);
    let tbs = der::seq(&[&der::int(1), &alg, &issuer.name.raw, &window.0.encode(), &window.1.encode(), &entries]);
    let sig = issuer.key.sign(DigestAlg::Sha256, &tbs).unwrap();
    CertificateList::parse(&der::seq(&[&tbs, &alg, &der::bit_string(&sig)])).unwrap()
}

/// Issue #7927: a delegated responder's word counts only while its own certificate is valid and
/// not revoked by the CRLs beside it, unless it carries id-pkix-ocsp-nocheck.
#[test]
fn a_delegated_responder_must_be_valid_and_unrevoked() {
    let ocsp_signing = extended_key_usage(&["1.3.6.1.5.5.7.3.9"]);
    let nocheck = der::seq(&[&der::oid("1.3.6.1.5.5.7.48.1.5"), &der::octets(&der::null())]);
    let r = root();
    let signer = end_entity("Signer", &r);
    let at = day(6);
    let responder = |cn: &str, valid: (u32, u32), extra: &[Vec<u8>]| {
        let mut exts = vec![key_usage(DIGITAL_SIGNATURE), ocsp_signing.clone()];
        exts.extend_from_slice(extra);
        issue(cn, Some(&r), valid, &exts)
    };
    let revoked = RevocationStatus::Revoked { at: day(5) };
    let check_when = |resp: &Party, produced: Time, crls: &[CertificateList], complete: bool| {
        delegated_ocsp(&signer.cert, &r, resp, produced).check_with_crls(&signer.cert, &r.cert, at, &ResponderCrls::new(crls, &r.cert, complete))
    };
    let check_some = |resp: &Party, crls: &[CertificateList], complete: bool| check_when(resp, at, crls, complete);
    let check = |resp: &Party, crls: &[CertificateList]| check_some(resp, crls, true);

    // Controls: a current delegate answers; one without the OCSP-signing purpose does not.
    // (`issue` takes the serial from the name's length: the good and the revoked one differ.)
    let good = responder("Good Responder", FOREVER, &[]);
    assert_eq!(check(&good, &[]), revoked);
    let no_eku = issue("Responder Without EKU", Some(&r), FOREVER, &[key_usage(DIGITAL_SIGNATURE)]);
    assert_eq!(check(&no_eku, &[]), RevocationStatus::Unknown);

    // Expired, and not yet valid, at the validation time.
    let expired = responder("Expired Responder", (2020, 2025), &[]);
    assert_eq!(check(&expired, &[]), RevocationStatus::Unknown);
    assert_eq!(check(&responder("Future Responder", (2027, 2040), &[]), &[]), RevocationStatus::Unknown);
    // producedAt is the responder's own claim: a retired key backdating it to when the
    // certificate was valid still proves nothing.
    let earlier = Time { year: 2025, month: 1, day: 1, hour: 12, minute: 0, second: 0 };
    assert_eq!(check_when(&expired, earlier, &[], true), RevocationStatus::Unknown);
    // Valid at the validation time, but not yet when it says it produced the response.
    assert_eq!(check_when(&responder("Recent Responder", (2025, 2040), &[]), earlier, &[], true), RevocationStatus::Unknown);

    // Revoked by a CRL from the same evidence: untrusted, unless it says not to check it.
    let revoked_responder = responder("Revoked Responder", FOREVER, &[]);
    assert_eq!(check(&revoked_responder, &[crl_revoking(&r, &revoked_responder.cert.serial)]), RevocationStatus::Unknown);
    let unchecked = responder("Unchecked Responder", FOREVER, &[nocheck]);
    assert_eq!(check(&unchecked, &[crl_revoking(&r, &unchecked.cert.serial)]), revoked);
    // A CRL that revokes someone else leaves the responder alone.
    assert_eq!(check(&good, &[crl_revoking(&r, &revoked_responder.cert.serial)]), revoked);
    // A CRL issued after the validation time still says the responder was revoked in May.
    let later = (Time { year: 2026, month: 12, day: 1, hour: 12, minute: 0, second: 0 }, time(2027));
    assert_eq!(check(&revoked_responder, &[crl_revoking_in(&r, &revoked_responder.cert.serial, later)]), RevocationStatus::Unknown);
    // Nor can a revoked key escape its revocation by backdating producedAt before it.
    assert_eq!(check_when(&revoked_responder, earlier, &[crl_revoking(&r, &revoked_responder.cert.serial)], true), RevocationStatus::Unknown);

    // When a cap left CRLs unread, a delegate cannot be shown unrevoked; the issuer answering
    // for itself, or a delegate that says not to check it, still counts.
    assert_eq!(check_some(&good, &[crl_revoking(&r, &revoked_responder.cert.serial)], false), RevocationStatus::Unknown);
    assert_eq!(check_some(&unchecked, &[], false), revoked);
    assert_eq!(check_some(&r, &[], false), revoked);
}

/// Like `verdict`, but with a whole `TrustStore`.
fn verdict_with(leaf: Party, embedded: Vec<Certificate>, trust: &TrustStore) -> (Status, Vec<String>) {
    let id = DigitalId { key: leaf.key, certificate: leaf.cert, chain: embedded, friendly_name: None };
    let doc = Document::open(Arc::new(fixture())).unwrap();
    let opts = SignOptions { page: 0, rect: None, date: "D:20260601120000Z".into(), ..SignOptions::default() };
    let signed = pdfcraft_sign::sign(&doc, &id, &opts).unwrap();
    let s = signatures(&Document::open(Arc::new(signed.clone())).unwrap(), &signed, trust).into_iter().rfind(|s| s.signed).unwrap();
    (s.status, s.details.iter().map(|d| d.message.clone()).collect())
}

#[test]
fn a_trust_list_is_off_by_default_and_named_when_it_vouches() {
    use pdfcraft_sign::trust::TrustList;
    let r = root();
    let i = ca("Issuing CA", &r, None);
    let leaf = |cn: &str| end_entity(cn, &i);
    let list = TrustList::from_bytes("Test List", &r.cert.raw).unwrap();

    // Nothing is trusted unless asked for.
    let none = TrustStore::default();
    assert!(none.lists.is_empty() && none.certs.is_empty());
    let (status, details) = verdict_with(leaf("Signer A"), vec![i.cert.clone()], &none);
    assert_eq!(status, Status::Unknown, "{details:?}");

    // With the list loaded, the same signature is valid and says which list vouched.
    let with_list = TrustStore { lists: vec![list.clone()], ..TrustStore::default() };
    let (status, details) = verdict_with(leaf("Signer B"), vec![i.cert.clone()], &with_list);
    assert_eq!(status, Status::Valid, "{details:?}");
    assert!(details.iter().any(|d| d.contains("Test List")), "{details:?}");

    // The user's own list wins over a loaded one that holds the same certificate.
    let both = TrustStore { certs: vec![r.cert.clone()], lists: vec![list.clone()] };
    assert_eq!(both.source_of(&r.cert), Some(pdfcraft_sign::TrustSource::User));
    assert_eq!(with_list.source_of(&r.cert), Some(pdfcraft_sign::TrustSource::List("Test List".into())));
    assert_eq!(none.source_of(&r.cert), None);

    // A list does not make a subscriber a CA: the forged identity stays unknown.
    let subscriber = end_entity("Ordinary Subscriber", &r);
    let forged = end_entity("Forged Identity", &subscriber);
    let (status, details) = verdict_with(forged, vec![subscriber.cert.clone()], &with_list);
    assert_eq!(status, Status::Unknown, "{details:?}");
}

/// A time-stamp authority that answers in-process, with whatever certificate it is given.
struct Stamper {
    key: PrivateKey,
    cert: Certificate,
    time: Time,
}

impl pdfcraft_sign::TimestampAuthority for Stamper {
    fn timestamp(&self, request: &[u8]) -> Result<Vec<u8>, pdfcraft_sign::SignError> {
        let q = pdfcraft_sign::timestamp::parse_request(request)?;
        pdfcraft_sign::timestamp::respond(
            pdfcraft_sign::timestamp::TimestampSigner {
                key: &self.key,
                certificate: &self.cert,
                chain: &[],
                digest: pdfcraft_sign::DigestAlg::Sha256,
            },
            pdfcraft_sign::timestamp::TimestampIssuance { query: &q, policy: "1.2.3.4", generation_time: self.time, serial: 7 },
        )
    }
}

#[test]
fn a_list_vouches_for_a_signer_whose_file_carries_only_its_leaf_and_never_for_a_time_stamp_authority() {
    use pdfcraft_sign::trust::TrustList;
    // The shape of a CAdES signature under a qualified service (#775): the list holds the issuing
    // CA (not a root), the CMS embeds only the leaf, and the time-stamp authority is not the user's.
    let r = root();
    let i = ca("Issuing CA", &r, None);
    let leaf = end_entity("Signer", &i);
    // A real time-stamp authority: its certificate is issued for time stamping (RFC 3161 §2.3).
    let tsa = issue(
        "Some Stamper",
        Some(&root()),
        FOREVER,
        &[basic_constraints(false, None), key_usage(DIGITAL_SIGNATURE), extended_key_usage(&["1.3.6.1.5.5.7.3.8"])],
    );
    let stamped_at = time(2026);
    let stamper = Stamper { key: tsa.key, cert: tsa.cert.clone(), time: stamped_at };
    let id = DigitalId { key: leaf.key, certificate: leaf.cert, chain: Vec::new(), friendly_name: None };
    let doc = Document::open(Arc::new(fixture())).unwrap();
    let opts = SignOptions { page: 0, rect: None, date: "D:20260601120000Z".into(), ..SignOptions::default() };
    let signed = pdfcraft_sign::sign_with_timestamp(&doc, &id, &opts, &stamper).unwrap();
    let check =
        |trust: &TrustStore| signatures(&Document::open(Arc::new(signed.clone())).unwrap(), &signed, trust).into_iter().rfind(|s| s.signed).unwrap();
    let said = |s: &pdfcraft_sign::SignatureInfo, what: &str| s.details.iter().any(|d| d.message.contains(what));

    // Nothing loaded: unknown.
    let s = check(&TrustStore::default());
    assert_eq!(s.status, Status::Unknown, "{:?}", s.details);

    // The list with the issuing CA completes the chain the file leaves out: valid, and named.
    let list = TrustList::from_bytes("Test List", &i.cert.raw).unwrap();
    let s = check(&TrustStore { lists: vec![list.clone()], ..TrustStore::default() });
    assert_eq!(s.status, Status::Valid, "{:?}", s.details);
    assert!(said(&s, "trust list “Test List”"), "{:?}", s.details);
    assert!(s.timestamp && s.timestamp_time.is_none(), "{:?}", s.details);

    // A list that holds the authority's own certificate does not make its time trusted.
    let both = TrustList::from_bytes("Both", &[i.cert.raw.clone(), tsa.cert.raw.clone()].concat()).unwrap();
    let s = check(&TrustStore { lists: vec![both], ..TrustStore::default() });
    assert_eq!(s.status, Status::Valid, "{:?}", s.details);
    assert_eq!(s.timestamp_time, None, "{:?}", s.details);
    assert!(said(&s, "unverified timestamp"), "{:?}", s.details);

    // The user's own certificate for the authority is their decision, and it does.
    let s = check(&TrustStore { certs: vec![tsa.cert.clone()], lists: vec![list] });
    assert_eq!((s.status, s.timestamp_time), (Status::Valid, Some(stamped_at)), "{:?}", s.details);
}
