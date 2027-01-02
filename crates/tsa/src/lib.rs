//! The HTTPS transport behind PAdES B-T signing.
//!
//! `pdfcraft-sign` builds and validates every RFC 3161 message but never opens a socket: it
//! asks a [`TimestampAuthority`] for the token. This crate is that authority for a remote TSA,
//! reached over the network. Requests go only to the URL the caller names, and the reply is
//! validated by `pdfcraft-sign` before its token is attached to a signature, so a wrong or
//! hostile answer fails the signing before any file is written.
//!
//! Two transports exist because authorities publish their service differently:
//!
//! - [`Transport::Rfc3161`] posts the `TimeStampReq` itself (`application/timestamp-query`),
//!   the plain RFC 3161 protocol.
//! - [`Transport::SoapEstampar`] wraps it in the SOAP call the Banco Central de Costa Rica
//!   publishes for its SINPE TSA (`SellarTiempo.asmx`, `Estampar`), which takes and returns the
//!   request and reply as base64 `binary`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use pdfcraft_sign::{Certificate, SignError, TimestampAuthority};

pub mod ltv;

/// How long one timestamp request may take, connection and reply included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

/// The largest reply accepted (a token with its chain is a few kilobytes; the signing crate
/// caps the token itself at 2 MiB).
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;

/// The SOAP namespace of the SINPE `SellarTiempo` service.
const SINPE_NAMESPACE: &str = "http://sinpe.cr/webservices/Fdi.Timestamp";

/// How the authority publishes its service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// Plain RFC 3161: the request is posted as `application/timestamp-query`.
    Rfc3161,
    /// The SINPE `Estampar` SOAP call: the request and the reply are base64 inside XML.
    SoapEstampar,
}

/// An RFC 3161 authority reached over HTTP(S).
#[derive(Clone, Debug)]
pub struct HttpTsa {
    url: String,
    timeout: Duration,
    transport: Transport,
    /// The certificates of the token the authority answered last, so a caller can put the
    /// timestamp authority's chain in the document's long-term validation store.
    last_token_certs: Arc<Mutex<Vec<Certificate>>>,
    /// The certificate that signed the last token (its signer), so evidence gathering follows
    /// the signer's own chain rather than the first certificate in the token.
    last_token_signer: Arc<Mutex<Option<Certificate>>>,
}

impl HttpTsa {
    /// A plain RFC 3161 client for `url`, which must be an `http://` or `https://` address.
    /// Prefer HTTPS: the reply carries the TSA's certificate, but only a verified connection
    /// proves the authority is the one it claims to be.
    pub fn new(url: impl Into<String>) -> Result<Self, SignError> {
        Self::with_transport(url, Transport::Rfc3161)
    }

    /// A client for the Banco Central de Costa Rica's SINPE TSA (`SellarTiempo.asmx`), which
    /// speaks SOAP rather than the plain RFC 3161 media type.
    pub fn sinpe(url: impl Into<String>) -> Result<Self, SignError> {
        Self::with_transport(url, Transport::SoapEstampar)
    }

    /// Pick the transport from the URL: the SINPE `SellarTiempo` service (and any `.asmx`
    /// endpoint) speaks SOAP; every other address is plain RFC 3161.
    pub fn for_url(url: impl Into<String>) -> Result<Self, SignError> {
        let url = url.into();
        // Only the scheme, host and path choose the transport: a query string or fragment never
        // does (an RFC 3161 URL such as ".../stamp?source=legacy.asmx" stays RFC 3161).
        let lower = url.trim().to_ascii_lowercase();
        let endpoint = lower.split(['?', '#']).next().unwrap_or("");
        let after_scheme = endpoint.split_once("://").map_or("", |(_, rest)| rest);
        let (host_port, path) = after_scheme.split_once('/').unwrap_or((after_scheme, ""));
        let host = host_port.split(':').next().unwrap_or("");
        let soap = path.to_ascii_lowercase().ends_with(".asmx") || host == "tsa.sinpe.fi.cr";
        Self::with_transport(url, if soap { Transport::SoapEstampar } else { Transport::Rfc3161 })
    }

    fn with_transport(url: impl Into<String>, transport: Transport) -> Result<Self, SignError> {
        let url = url.into();
        let url = url.trim().to_string();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(SignError::Authority(format!("{url:?} is not an http:// or https:// timestamp authority URL")));
        }
        Ok(Self { url, timeout: DEFAULT_TIMEOUT, transport, last_token_certs: Arc::default(), last_token_signer: Arc::default() })
    }

    /// Use `timeout` for the whole request instead of [`DEFAULT_TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The authority's URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// How the authority publishes its service.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// The certificates carried by the last token the authority answered (its chain, when it
    /// embeds one), for the document's long-term validation store. Empty until one is asked.
    pub fn last_token_certs(&self) -> Vec<Certificate> {
        self.last_token_certs.lock().map(|c| c.clone()).unwrap_or_default()
    }

    /// The certificate that signed the last token (identified by its `SignerInfo`), for the
    /// authority's own chain: a token may carry other end-entity certificates before it.
    pub fn last_token_signer(&self) -> Option<Certificate> {
        self.last_token_signer.lock().ok().and_then(|s| s.clone())
    }

    /// Remember the token's certificates, best effort: evidence gathering must never fail a
    /// signature that already succeeded.
    fn remember_token(&self, response: &[u8]) {
        // TimeStampResp ::= SEQUENCE { status PKIStatusInfo, timeStampToken OPTIONAL }
        let Ok(top) = pdfcraft_sign::der::Tlv::parse_all(response) else { return };
        let Ok(reply) = top.expect(pdfcraft_sign::der::tag::SEQUENCE, "TimeStampResp") else { return };
        let Ok(children) = reply.children() else { return };
        let Some(token) = children.get(1) else { return };
        let Ok(token) = pdfcraft_sign::timestamp::parse_token(token.raw) else { return };
        let signer = token.signer_certificate();
        if let Ok(mut certs) = self.last_token_certs.lock() {
            *certs = pdfcraft_sign::timestamp::token_certs(&token.raw);
        }
        if let Ok(mut last) = self.last_token_signer.lock() {
            *last = signer;
        }
    }

    fn post(&self, body: &[u8], content_type: &str, soap_action: Option<&str>) -> Result<Vec<u8>, SignError> {
        // The OS checks each certificate chain itself (rustls-platform-verifier): no bundled
        // root list, and roots the OS fetches or antivirus HTTPS scanning installs still work.
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(self.timeout))
            .http_status_as_error(false)
            .user_agent(concat!("PdfCraft/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent();
        let mut request = agent
            .post(&self.url)
            .header("Content-Type", content_type)
            .header("Accept", if soap_action.is_some() { "text/xml" } else { "application/timestamp-reply" });
        if let Some(action) = soap_action {
            request = request.header("SOAPAction", action);
        }
        let mut reply = request.send(body).map_err(|e| SignError::Authority(format!("{}: {e}", self.url)))?;
        let status = reply.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(SignError::Authority(format!("{} answered HTTP {status}", self.url)));
        }
        reply
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE)
            .read_to_vec()
            .map_err(|e| SignError::Authority(format!("{}: reading the reply: {e}", self.url)))
    }
}

impl TimestampAuthority for HttpTsa {
    fn timestamp(&self, request: &[u8]) -> Result<Vec<u8>, SignError> {
        match self.transport {
            Transport::Rfc3161 => {
                let body = self.post(request, "application/timestamp-query", None)?;
                if body.is_empty() {
                    return Err(SignError::Authority(format!("{} answered with an empty body", self.url)));
                }
                self.remember_token(&body);
                Ok(body)
            }
            Transport::SoapEstampar => {
                let envelope = soap_envelope(&base64::engine::general_purpose::STANDARD.encode(request));
                let reply = self.post(envelope.as_bytes(), "text/xml; charset=utf-8", Some(&format!("{SINPE_NAMESPACE}/Estampar")))?;
                let text = String::from_utf8_lossy(&reply);
                if let Some(fault) = between(&text, "<faultstring>", "</faultstring>").or_else(|| between(&text, "<soap:Fault>", "</soap:Fault>")) {
                    return Err(SignError::Authority(format!("{} refused the request: {}", self.url, fault.trim())));
                }
                let encoded = between(&text, "<EstamparResult>", "</EstamparResult>")
                    .ok_or_else(|| SignError::Authority(format!("{} answered without an EstamparResult", self.url)))?;
                let token = base64::engine::general_purpose::STANDARD
                    .decode(encoded.trim())
                    .map_err(|e| SignError::Authority(format!("{} answered with invalid base64: {e}", self.url)))?;
                if token.is_empty() {
                    return Err(SignError::Authority(format!("{} answered with an empty stamp", self.url)));
                }
                self.remember_token(&token);
                Ok(token)
            }
        }
    }
}

fn soap_envelope(base64_request: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<soap:Envelope xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\">\
<soap:Body><Estampar xmlns=\"{SINPE_NAMESPACE}\"><request>{base64_request}</request></Estampar></soap:Body></soap:Envelope>"
    )
}

/// The text between `open` and the next `close`, when both are there.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_urls_are_accepted() {
        assert!(HttpTsa::new("https://tsa.example/tsr").is_ok());
        assert!(HttpTsa::new("http://tsa.example/tsr").is_ok());
        for bad in ["", "tsa.example", "file:///tmp/tsr", "ftp://tsa.example"] {
            assert!(HttpTsa::new(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn the_transport_follows_the_host_and_path_only() {
        let transport = |url: &str| HttpTsa::for_url(url).unwrap().transport();
        assert_eq!(transport("http://tsa.sinpe.fi.cr/tsa/SellarTiempo.asmx"), Transport::SoapEstampar);
        assert_eq!(transport("https://tsa.example/v1/Timestamp.asmx?x=1"), Transport::SoapEstampar);
        // A query value that looks like the SOAP endpoint does not switch an RFC 3161 URL to SOAP.
        assert_eq!(transport("https://tsa.example/stamp?source=legacy.asmx"), Transport::Rfc3161);
        assert_eq!(transport("https://tsa.example/stamp#legacy.asmx"), Transport::Rfc3161);
        assert_eq!(transport("https://tsa.example/stamp"), Transport::Rfc3161);
    }

    #[test]
    fn the_url_keeps_its_shape() {
        let tsa = HttpTsa::new("  https://tsa.example/tsr  ").unwrap();
        assert_eq!(tsa.url(), "https://tsa.example/tsr");
        assert_eq!(tsa.transport(), Transport::Rfc3161);
        assert_eq!(tsa.with_timeout(Duration::from_secs(3)).timeout, Duration::from_secs(3));
    }

    #[test]
    fn the_sinpe_call_wraps_the_request_in_its_soap_envelope() {
        let tsa = HttpTsa::sinpe("http://tsa.sinpe.fi.cr/tsa/SellarTiempo.asmx").unwrap();
        assert_eq!(tsa.transport(), Transport::SoapEstampar);
        let envelope = soap_envelope("AAEC");
        assert!(envelope.contains("<Estampar xmlns=\"http://sinpe.cr/webservices/Fdi.Timestamp\">"));
        assert!(envelope.contains("<request>AAEC</request>"));
        assert!(envelope.contains("soap:Envelope"));
    }

    #[test]
    fn the_stamp_is_read_out_of_the_soap_reply() {
        let reply = "<soap:Envelope><soap:Body><EstamparResponse xmlns=\"x\"><EstamparResult>AAEC</EstamparResult></EstamparResponse></soap:Body></soap:Envelope>";
        assert_eq!(between(reply, "<EstamparResult>", "</EstamparResult>"), Some("AAEC"));
        let fault = "<soap:Fault><faultcode>soap:Server</faultcode><faultstring>no</faultstring></soap:Fault>";
        assert_eq!(between(fault, "<faultstring>", "</faultstring>"), Some("no"));
        assert_eq!(between("<html/>", "<EstamparResult>", "</EstamparResult>"), None);
    }
}
