//! Long-term validation evidence (PAdES B-LT): the certificates and revocation material a
//! validator needs to judge a signature after its CA has stopped answering.
//!
//! The signing crate parses and verifies CRLs and OCSP responses; this module is the part that
//! goes and gets revocation evidence from the URLs the certificates themselves publish. Nothing
//! is fetched unless the caller asks for evidence, a CRL is only kept when it verifies against
//! the issuer's key and covers the certificate, and an OCSP response must fall inside its own
//! validity window. Every link left without evidence is reported in [`Gathered::missing`], so no
//! caller presents a store with gaps as a completed long-term validation.

use pdfcraft_sign::dss::Evidence;
use pdfcraft_sign::revocation::{CertId, CertificateList, OcspResponse, RevocationStatus};
use pdfcraft_sign::{Certificate, DigestAlg, SignError, Time};

/// How long one request may take, connection and reply included.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// The largest answer accepted (the signing crate caps parsing at 2 MiB).
const MAX_ANSWER: u64 = 4 * 1024 * 1024;

/// Evidence gathered for a chain, and what it does not cover.
pub struct Gathered {
    pub evidence: Evidence,
    /// One description per chain link for which neither an OCSP response nor a CRL covering it
    /// at the signing time could be obtained: long-term validation is incomplete for them.
    pub missing: Vec<String>,
}

/// Certificates and revocation evidence for `chain` (leaf first, root last) as of `at`: every
/// certificate is embedded, and for each link below the root an OCSP response is fetched, or a
/// CRL where the responder is silent. A link that yields neither is listed in `missing` (its
/// certificate is still embedded), so the caller can say the evidence is incomplete.
pub fn evidence(chain: &[Certificate], at: Time) -> Result<Gathered, SignError> {
    let mut gathered = Gathered { evidence: Evidence::default(), missing: Vec::new() };
    for cert in chain {
        if !gathered.evidence.certs.iter().any(|c| c == &cert.raw) {
            gathered.evidence.certs.push(cert.raw.clone());
        }
    }
    // A chain that does not end at a self-signed certificate is truncated: say so, rather than
    // letting its last certificate look like a root with nothing left to check.
    if let Some(last) = chain.last()
        && !last.is_self_signed()
    {
        gathered.missing.push(format!("issuer certificate of {} (not in the chain)", last.display_name()));
    }
    for pair in chain.windows(2) {
        let (cert, issuer) = (&pair[0], &pair[1]);
        // OCSP first: the responder answers per certificate, which is the evidence most
        // validators look for, and it keeps the store small. A CRL goes in only when the
        // responder gave nothing covering this link inside its window.
        if let Some(ocsp) = fetch_ocsp(cert, issuer, at) {
            if !gathered.evidence.ocsps.iter().any(|o| o == &ocsp) {
                gathered.evidence.ocsps.push(ocsp);
            }
            continue;
        }
        if let Some(crl) = fetch_crl(cert, issuer, at) {
            if !gathered.evidence.crls.iter().any(|c| c == &crl) {
                gathered.evidence.crls.push(crl);
            }
            continue;
        }
        gathered.missing.push(format!("{} (issued by {})", cert.display_name(), issuer.display_name()));
    }
    Ok(gathered)
}

/// The chain of `leaf` through `pool` by issuer name and signature, leaf first: stops at a
/// self-signed certificate, one already in the chain, or when no issuer in `pool` verifies the
/// last one. A token carries its certificates unordered, so the chain has to be rebuilt rather
/// than assumed; the signature check keeps two CA certificates that share a subject name apart.
pub fn chain_from(leaf: &Certificate, pool: &[Certificate]) -> Vec<Certificate> {
    let mut chain = vec![leaf.clone()];
    for _ in 0..8 {
        let Some(last) = chain.last() else { break };
        if last.is_self_signed() {
            break;
        }
        let found = pool.iter().find(|c| c.subject.raw == last.issuer.raw && c.raw != last.raw && last.signed_by(&c.public_key));
        let Some(issuer) = found else { break };
        if chain.iter().any(|c| c.raw == issuer.raw) {
            break;
        }
        chain.push(issuer.clone());
    }
    chain
}

/// Add `other`'s material and gaps to `into`, skipping duplicates.
pub fn merge(into: &mut Gathered, other: Gathered) {
    for c in other.evidence.certs {
        if !into.evidence.certs.contains(&c) {
            into.evidence.certs.push(c);
        }
    }
    for o in other.evidence.ocsps {
        if !into.evidence.ocsps.contains(&o) {
            into.evidence.ocsps.push(o);
        }
    }
    for c in other.evidence.crls {
        if !into.evidence.crls.contains(&c) {
            into.evidence.crls.push(c);
        }
    }
    for m in other.missing {
        if !into.missing.contains(&m) {
            into.missing.push(m);
        }
    }
}

/// The first CRL of `cert` that downloads, verifies against `issuer` and covers `cert`.
fn fetch_crl(cert: &Certificate, issuer: &Certificate, at: Time) -> Option<Vec<u8>> {
    for url in &cert.crl_urls {
        let Ok(bytes) = get(url) else { continue };
        let Ok(crl) = CertificateList::parse(&bytes) else { continue };
        if matches!(crl.check(cert, issuer, at), RevocationStatus::Good | RevocationStatus::Revoked { .. }) {
            return Some(bytes);
        }
    }
    None
}

/// The first OCSP response for `cert` that answers and covers it at `at`. A response whose
/// delegated responder certificate the authority does not embed cannot be verified here; its
/// stated status is still embedded when it is inside its own window, for a validator that
/// brings the responder's trust itself. A stale response (`nextUpdate` before `at`) never counts,
/// so the CRL fallback still runs.
fn fetch_ocsp(cert: &Certificate, issuer: &Certificate, at: Time) -> Option<Vec<u8>> {
    // OCSPRequest ::= SEQUENCE { tbsRequest SEQUENCE { requestList SEQUENCE OF
    // Request } }, Request ::= SEQUENCE { reqCert CertID }.
    let id = CertId::build(cert, issuer, DigestAlg::Sha1);
    let request = pdfcraft_sign::der::seq(&[&pdfcraft_sign::der::seq(&[&pdfcraft_sign::der::seq(&[&pdfcraft_sign::der::seq(&[&id.encode()])])])]);
    for url in &cert.ocsp_urls {
        let Ok(bytes) = post(url, &request, "application/ocsp-request", "application/ocsp-response") else { continue };
        let Ok(response) = OcspResponse::parse(&bytes) else { continue };
        let verdict = response.check(cert, issuer, at);
        let stated = response.stated_status(cert, issuer, at);
        let covers = matches!(verdict, RevocationStatus::Good | RevocationStatus::Revoked { .. })
            || matches!(stated, Some(RevocationStatus::Good | RevocationStatus::Revoked { .. }));
        if covers {
            return Some(bytes);
        }
    }
    None
}

/// One HTTP(S) GET through the OS trust store, bounded in time and size.
fn get(url: &str) -> Result<Vec<u8>, SignError> {
    exchange(url, None, "application/pkix-crl", MAX_ANSWER)
}

/// One HTTP(S) POST of an OCSP request, through the same verified transport.
fn post(url: &str, body: &[u8], content_type: &str, accept: &str) -> Result<Vec<u8>, SignError> {
    exchange(url, Some((body, content_type)), accept, MAX_ANSWER)
}

fn exchange(url: &str, body: Option<(&[u8], &str)>, accept: &str, limit: u64) -> Result<Vec<u8>, SignError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(SignError::Authority(format!("{url:?} is not an http:// or https:// address")));
    }
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .user_agent(concat!("PdfCraft/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent();
    let mut request = match body {
        Some((body, content_type)) => agent.post(url).header("Content-Type", content_type).header("Accept", accept).send(body),
        None => agent.get(url).header("Accept", accept).call(),
    }
    .map_err(|e| SignError::Authority(format!("{url}: {e}")))?;
    let status = request.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(SignError::Authority(format!("{url} answered HTTP {status}")));
    }
    request.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| SignError::Authority(format!("{url}: reading the answer: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_urls_are_fetched() {
        assert!(get("file:///etc/passwd").is_err());
        assert!(get("crl.example/x.crl").is_err());
    }

    #[test]
    fn an_empty_chain_has_no_evidence() {
        let g = evidence(&[], Time::from_unix(0)).unwrap();
        assert!(g.evidence.certs.is_empty() && g.evidence.crls.is_empty() && g.evidence.ocsps.is_empty());
        assert!(g.missing.is_empty());
    }
}
