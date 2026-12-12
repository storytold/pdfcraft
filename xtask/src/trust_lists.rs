//! `cargo xtask trust-lists [--out FILE] [--skip CC,CC]`: write `dist/trust/eutl-qualified-ca.der`, the CA
//! certificates of the qualified trust services in the EU Trusted Lists (eIDAS, ETSI TS 119 612).
//!
//! The file is a trust list for the user to load: the `eu_trusted_list` argument of the `sign_trust`
//! tool. It is not part of the repository or of any binary. The lists are published under
//! CC BY 4.0 by the European Commission and the Member States' supervisory bodies: keep that
//! attribution when passing the file on.
//!
//! Fetches the List of Trusted Lists from the European Commission, then every national list it
//! points to (XML), and keeps the certificates of services of type `CA/QC` whose status is
//! `granted` or `recognisedatnationallevel`. Withdrawn and deprecated services are left out, and
//! so are the ones that issue only certificates for web site authentication (QWAC CAs): their
//! `AdditionalServiceInformation` names `ForWebSiteAuthentication` and neither `ForeSignatures`
//! nor `ForeSeals`. A service that says nothing about it is kept.
//!
//! A service is read through its current entry only (the `ServiceInformation` directly in its
//! `TSPService`), and its certificates only from that entry's digital identity. A certificate that
//! one current entry lists as granted and another lists as withdrawn is kept: the granted entry
//! vouches for it (two certificates on the Romanian list are in that case).
//!
//! The run is complete or nothing: a national list that can't be read (a server down, an expired
//! TLS certificate) stops it and writes nothing. `--skip CC,CC` leaves out the national lists of
//! the named territories (the codes the lists use: `EL` for Greece, not `GR`) and says so on the
//! first line and in the receipt, so a bundle without a country's CAs can't pass for a full one. A
//! code that names no list is refused. Nothing else is fetched, TLS checks are never turned off,
//! and a list is never taken from anywhere but its own address.
//!
//! Not done, and why it matters:
//! - Only a service's current status is read, not its `ServiceHistory`. Whether a CA vouched is
//!   judged as of today, not when the document was signed (ETSI TS 119 615 does the latter): a
//!   service withdrawn since drops out, so its older signatures show as unknown, and one granted
//!   since vouches for older signatures too.
//! - `TSA/QTST` (qualified time-stamp) services are not collected: a loaded trust list vouches for
//!   signers only, never for a time-stamp authority, so they would be dead weight in it. About a
//!   thousand are granted (1,081 certificates on 2026-10-11) and nine in ten of those are
//!   time-stamp units, not CAs; they would need a list of their own that vouches only for time
//!   stamps.
//!
//! Every certificate of an accepted service must be valid base64 and come to exactly one DER
//! SEQUENCE, the shape the trust list loader requires of each entry: a list with one that does not
//! fails, naming the service, and nothing is written, instead of a bundle that is silently
//! incomplete or that the loader refuses as damaged.
//!
//! The bundle is every certificate's DER, concatenated and sorted by SHA-256, so a rerun with the
//! same lists gives the same bytes. It replaces the previous file atomically (`craft::atomic`): a
//! write that fails, for a full disk say, leaves the previous bundle as it was. The XML signatures
//! on the lists are *not* checked, and nothing is pinned, so everything is fetched over HTTPS only:
//! a list the List of Trusted Lists points to with `http://` (Slovakia's does) is fetched from the
//! same address with `https://`, and curl refuses any other protocol, redirects included.
//!
//! So that a reviewer can compare a run with what the authorities published, each list's line
//! shows the sequence number and issue date it states, and the last line the SHA-256 of the file.
//!
//! Uses `curl` (macOS, Windows 10+ and Linux have it), like `cargo xtask models`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use sha2::{Digest, Sha256};

const LOTL: &str = "https://ec.europa.eu/tools/lotl/eu-lotl.xml";
const OUT: &str = "dist/trust/eutl-qualified-ca.der";
const TSL_XML: &str = "application/vnd.etsi.tsl+xml";
/// The largest list `fetch` accepts (the biggest national list is a few MB).
const MAX_LIST_BYTES: u64 = 64_000_000;
/// How often a list is tried before the run gives up on it.
const ATTEMPTS: u32 = 3;
/// How the lists write a certificate (XML base64Binary): the standard alphabet, padding present or
/// not. Everything else stays strict: a stray character, a one-character tail or non-zero trailing
/// bits is an error, not a certificate.
const BASE64: GeneralPurpose = GeneralPurpose::new(&STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent));

/// `url` with `https://` for `http://`: the lists are not signed-checked, so they are not fetched
/// over a channel anyone on the path could change.
fn https(url: &str) -> String {
    url.strip_prefix("http://").map_or_else(|| url.to_string(), |rest| format!("https://{rest}"))
}

/// Why one try at a list failed.
enum Failure {
    /// The answer is over [`MAX_LIST_BYTES`]: trying again would not change that.
    TooBig,
    Other(String),
}

/// At most `max` bytes of `reader`, or `None` if it holds more (it is not read any further).
fn read_bounded(reader: impl Read, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    reader.take(max + 1).read_to_end(&mut body)?;
    Ok((body.len() as u64 <= max).then_some(body))
}

/// One try: curl's answer, never more than [`MAX_LIST_BYTES`] of it in memory, whatever the
/// server says about its length and whichever curl is installed.
fn curl_once(url: &str) -> Result<Vec<u8>, Failure> {
    let other = |what: &str, e: &dyn std::fmt::Display| Failure::Other(format!("{what}: {e}"));
    let mut child = Command::new("curl")
        .args(["-sSfL", "--proto", "=https", "--proto-redir", "=https", "-m", "90", "--max-filesize"])
        .arg(MAX_LIST_BYTES.to_string())
        .arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| other("running curl", &e))?;
    let Some(stdout) = child.stdout.take() else { return Err(Failure::Other("curl gave no output".into())) };
    let body = read_bounded(stdout, MAX_LIST_BYTES);
    if !matches!(body, Ok(Some(_))) {
        // Over the limit, or unreadable: stop curl rather than leave it writing into a full pipe.
        child.kill().ok();
    }
    let mut message = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        stderr.read_to_string(&mut message).ok();
    }
    let status = child.wait().map_err(|e| other("waiting for curl", &e))?;
    judge(body, status.code(), &message)
}

/// curl's exit code for an answer over `--max-filesize` (CURLE_FILESIZE_EXCEEDED), which it gives
/// before writing anything when the server states the size.
const CURL_FILESIZE_EXCEEDED: i32 = 63;

/// What one try came to, from the bounded read of curl's output, curl's exit code (`None` if a
/// signal ended it) and what it said on stderr.
fn judge(body: std::io::Result<Option<Vec<u8>>>, code: Option<i32>, message: &str) -> Result<Vec<u8>, Failure> {
    match body {
        Ok(None) => Err(Failure::TooBig),
        Ok(Some(_)) if code == Some(CURL_FILESIZE_EXCEEDED) => Err(Failure::TooBig),
        Ok(Some(body)) if code == Some(0) => Ok(body),
        Ok(Some(_)) => Err(Failure::Other(message.trim().to_string())),
        Err(e) => Err(Failure::Other(format!("reading curl's output: {e}"))),
    }
}

/// Run `attempt` up to [`ATTEMPTS`] times, pausing `pause`, then twice that, between tries. Each
/// try starts from nothing: what a failed try wrote is never part of the next one's answer, which
/// curl's own `--retry` cannot promise when the output goes to a pipe.
fn with_retries(url: &str, pause: Duration, mut attempt: impl FnMut(&str) -> Result<Vec<u8>, Failure>) -> Result<Vec<u8>> {
    let mut last = String::new();
    for n in 0..ATTEMPTS {
        if n > 0 {
            std::thread::sleep(pause * 2u32.pow(n - 1));
        }
        match attempt(url) {
            Ok(body) => return Ok(body),
            Err(Failure::TooBig) => bail!("{url}: more than {MAX_LIST_BYTES} bytes"),
            Err(Failure::Other(e)) => last = e,
        }
    }
    bail!("{url}: {last} (after {ATTEMPTS} tries)")
}

fn fetch(url: &str) -> Result<String> {
    let url = https(url);
    let body = with_retries(&url, Duration::from_secs(2), curl_once)?;
    String::from_utf8(body).with_context(|| format!("{url}: not UTF-8"))
}

fn text<'a>(n: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.descendants().find(|d| d.has_tag_name(name)).and_then(|d| d.text()).map(str::trim)
}

/// A national list: its territory (ISO 3166-1 alpha-2, `EL` for Greece; empty if the pointer names
/// none) and its XML location.
type NationalList = (String, String);

/// Each national list in the List of Trusted Lists (not itself, not the post-Brexit UK list, which
/// the Commission still points to: a frozen copy, no longer an EU list).
fn national_lists(lotl: &str) -> Result<Vec<NationalList>> {
    let doc = roxmltree::Document::parse(lotl).context("parsing the LOTL")?;
    Ok(doc
        .descendants()
        .filter(|n| n.has_tag_name("OtherTSLPointer"))
        .filter(|n| n.descendants().any(|d| d.has_tag_name("MimeType") && d.text().map(str::trim) == Some(TSL_XML)))
        .filter(|n| text(*n, "SchemeTerritory") != Some("UK"))
        // A pointer that names no territory is still a list: fetched, but it can't be left out.
        .filter_map(|n| Some((text(n, "SchemeTerritory").unwrap_or_default().to_string(), text(n, "TSLLocation")?.to_string())))
        .filter(|(_, u)| !u.ends_with("eu-lotl.xml"))
        .collect())
}

/// What the command line asks for: where to write the bundle, and which territories' lists to
/// leave out (upper case; `--skip` may be given more than once).
fn options(args: &[String]) -> Result<(PathBuf, BTreeSet<String>)> {
    let usage = || anyhow!("usage: cargo xtask trust-lists [--out FILE] [--skip CC,CC]");
    let (mut out, mut skip) = (None, BTreeSet::new());
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or_else(usage)?;
        match flag.as_str() {
            "--out" if out.is_none() => out = Some(PathBuf::from(value)),
            "--skip" => {
                for code in value.split(',') {
                    let code = code.trim().to_ascii_uppercase();
                    if code.is_empty() {
                        return Err(usage());
                    }
                    skip.insert(code);
                }
            }
            _ => return Err(usage()),
        }
    }
    Ok((out.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(OUT)), skip))
}

/// The lists to fetch and the territories left out on request. A code that names no list is an
/// error that says which there are, so a typo does not quietly leave out nothing.
fn select(lists: Vec<NationalList>, skip: &BTreeSet<String>) -> Result<(Vec<NationalList>, Vec<String>)> {
    let mut known: Vec<&str> = lists.iter().map(|(territory, _)| territory.as_str()).collect();
    known.sort_unstable();
    known.dedup();
    let unknown: Vec<&str> = skip.iter().map(String::as_str).filter(|code| !known.contains(code)).collect();
    if !unknown.is_empty() {
        bail!("--skip {}: no such national list (there are lists for {})", unknown.join(","), known.join(", "));
    }
    let (left_out, kept): (Vec<_>, Vec<_>) = lists.into_iter().partition(|(territory, _)| skip.contains(territory));
    let mut skipped: Vec<String> = left_out.into_iter().map(|(territory, _)| territory).collect();
    skipped.sort_unstable();
    skipped.dedup();
    Ok((kept, skipped))
}

/// Whether a `CA/QC` service issues certificates that sign documents. Its additional service
/// information (ETSI TS 119 612 §5.5.9.4) says what the qualified certificates are for; a CA that
/// names only `ForWebSiteAuthentication` issues QWACs, which are not signing certificates.
fn issues_for_documents(svc: roxmltree::Node) -> bool {
    let uses: Vec<&str> = svc
        .descendants()
        .filter(|n| n.has_tag_name("AdditionalServiceInformation"))
        .flat_map(|n| n.descendants().filter(|d| d.has_tag_name("URI")).filter_map(|d| d.text()))
        .filter_map(|u| u.trim().rsplit('/').next())
        .collect();
    uses.iter().any(|u| matches!(*u, "ForeSignatures" | "ForeSeals")) || !uses.contains(&"ForWebSiteAuthentication")
}

/// Whether `der` is exactly one DER SEQUENCE, the shape of an X.509 certificate: the tag, a
/// definite length written the shortest way DER allows, and as many bytes after it as it says.
/// The trust list loader refuses a file whose entries are not of this shape, so none is written.
fn is_der_sequence(der: &[u8]) -> bool {
    let Some((&0x30, rest)) = der.split_first() else { return false };
    let Some((&first, rest)) = rest.split_first() else { return false };
    if first < 0x80 {
        return rest.len() == usize::from(first);
    }
    let count = usize::from(first & 0x7f);
    if count == 0 || count > 4 || rest.len() < count {
        return false;
    }
    let (length, body) = rest.split_at(count);
    let value = length.iter().fold(0usize, |acc, b| (acc << 8) | usize::from(*b));
    // Minimal: no leading zero byte, and not a length the short form could have held.
    length.first() != Some(&0) && value >= 0x80 && body.len() == value
}

/// One certificate as a list writes it: base64, with line breaks, that comes to one DER SEQUENCE.
fn decode_certificate(text: &str) -> Result<Vec<u8>> {
    let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let der = BASE64.decode(compact.as_bytes()).context("not valid base64")?;
    if !is_der_sequence(&der) {
        bail!("valid base64, but not one DER SEQUENCE ({} bytes)", der.len());
    }
    Ok(der)
}

/// The certificates a service's current entry names as its digital identity (ETSI TS 119 612
/// §5.5.3): `ServiceDigitalIdentity` > `DigitalId` > `X509Certificate`, and nowhere else in it.
fn identity_certificates<'a, 'input>(svc: roxmltree::Node<'a, 'input>) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> {
    svc.children()
        .filter(|n| n.has_tag_name("ServiceDigitalIdentity"))
        .flat_map(|n| n.children().filter(|d| d.has_tag_name("DigitalId")))
        .flat_map(|n| n.children().filter(|c| c.has_tag_name("X509Certificate")))
}

/// DER certificates of the granted qualified CA services of one list. A certificate of such a
/// service that can't be read fails the list, naming the service.
///
/// A service counts only through its current entry: the `ServiceInformation` that is a direct
/// child of its `TSPService`. What a service was before is `ServiceHistory` (a sequence of
/// `ServiceHistoryInstance`), and an element of that name found anywhere else is not read.
fn qualified_cas(list: &str) -> Result<Vec<Vec<u8>>> {
    let doc = roxmltree::Document::parse(list).context("parsing a trusted list")?;
    let mut out = Vec::new();
    let current =
        doc.descendants().filter(|n| n.has_tag_name("TSPService")).filter_map(|s| s.children().find(|c| c.has_tag_name("ServiceInformation")));
    for svc in current {
        let kind = text(svc, "ServiceTypeIdentifier").unwrap_or_default();
        let status = text(svc, "ServiceStatus").unwrap_or_default();
        let granted = status.ends_with("/granted") || status.ends_with("/recognisedatnationallevel");
        if kind.ends_with("/CA/QC") && granted && issues_for_documents(svc) {
            for c in identity_certificates(svc) {
                let der = decode_certificate(c.text().unwrap_or_default())
                    .with_context(|| format!("a certificate of the service \"{}\"", text(svc, "Name").unwrap_or("(unnamed)")))?;
                out.push(der);
            }
        }
    }
    Ok(out)
}

/// Which edition of a list was read: its sequence number and issue date, as the list states them
/// (ETSI TS 119 612 §5.3.2, §5.3.9). The XML signatures are not checked, so these let a reviewer
/// compare a run with the published list. Informational: a list that omits them is still read.
fn list_edition(list: &str) -> String {
    let Ok(doc) = roxmltree::Document::parse(list) else { return "edition unreadable".into() };
    let root = doc.root_element();
    let say = |name: &str| text(root, name).filter(|t| !t.is_empty()).unwrap_or("not stated").to_string();
    format!("sequence {}, issued {}", say("TSLSequenceNumber"), say("ListIssueDateTime"))
}

pub fn run(args: &[String]) -> Result<()> {
    let (out, skip) = options(args)?;
    let (lists, skipped) = select(national_lists(&fetch(LOTL)?)?, &skip)?;
    let left_out = skipped.join(", ");
    if skipped.is_empty() {
        println!("{} national trusted lists", lists.len());
    } else {
        println!("{} national trusted lists, {} left out on request ({left_out})", lists.len(), skipped.len());
    }
    let mut certs: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    let mut failed = Vec::new();
    for (territory, url) in &lists {
        match fetch(url).and_then(|l| qualified_cas(&l).map(|found| (list_edition(&l), found))) {
            Ok((edition, found)) => {
                println!("  {url}: {} certificates ({edition})", found.len());
                for der in found {
                    certs.insert(Sha256::digest(&der).into(), der);
                }
            }
            Err(e) => {
                eprintln!("  {url}: {e:#}");
                failed.push(if territory.is_empty() { url.clone() } else { format!("{url} ({territory})") });
            }
        }
    }
    if !failed.is_empty() {
        bail!(
            "{} list(s) could not be read (rerun later, or leave a country's list out with --skip CC; the bundle was not changed): {}",
            failed.len(),
            failed.join(", ")
        );
    }
    let bundle: Vec<u8> = certs.values().flatten().copied().collect();
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    craft::atomic::atomic_write(&out, &bundle).with_context(|| format!("writing {}", out.display()))?;
    let digest: String = Sha256::digest(&bundle).iter().map(|b| format!("{b:02x}")).collect();
    if !skipped.is_empty() {
        println!("Left out on request: {left_out}. A signer whose CA is listed only there stays unknown with this file.");
    }
    println!(
        "{} certificates, {} bytes, SHA-256 {digest} -> {}\nLoad it with the sign_trust tool: {{\"tool\": \"sign_trust\", \"args\": {{\"eu_trusted_list\": \"<path>\"}}}} (the path must be inside the --root of the session). Source: the EU Trusted Lists (CC BY 4.0, European Commission and Member States' supervisory bodies).",
        certs.len(),
        bundle.len(),
        out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD as ENCODER;

    use super::*;

    /// A stand-in for a certificate that is well-formed where it matters here: SEQUENCE { INTEGER n }.
    fn cert(n: u8) -> (String, Vec<u8>) {
        let der = vec![0x30, 3, 2, 1, n];
        (ENCODER.encode(&der), der)
    }

    fn service(name: &str, kind: &str, status: &str, info: &[&str], cert: &str) -> String {
        let uris: String = info.iter().map(|i| format!("<URI>http://uri.etsi.org/TrstSvc/TrustedList/SvcInfoExt/{i}</URI>")).collect();
        let extension = if info.is_empty() {
            String::new()
        } else {
            format!(
                "<ServiceInformationExtensions><Extension><AdditionalServiceInformation>{uris}</AdditionalServiceInformation></Extension></ServiceInformationExtensions>"
            )
        };
        format!(
            "<TSPService><ServiceInformation><ServiceTypeIdentifier>http://uri.etsi.org/TrstSvc/Svctype/{kind}</ServiceTypeIdentifier>\
             <ServiceName><Name xml:lang=\"en\">{name}</Name></ServiceName>\
             <ServiceDigitalIdentity><DigitalId><X509Certificate>{cert}</X509Certificate></DigitalId></ServiceDigitalIdentity>\
             <ServiceStatus>http://uri.etsi.org/TrstSvc/TrustedList/Svcstatus/{status}</ServiceStatus>{extension}</ServiceInformation></TSPService>"
        )
    }

    fn list_of(services: &[String]) -> String {
        format!("<TrustServiceStatusList>{}</TrustServiceStatusList>", services.concat())
    }

    #[test]
    fn every_try_starts_from_nothing_and_an_oversize_answer_is_not_retried() {
        let mut calls = 0;
        let body = with_retries("u", Duration::ZERO, |_| {
            calls += 1;
            if calls < 3 { Err(Failure::Other("connection reset".into())) } else { Ok(b"<ok/>".to_vec()) }
        })
        .unwrap();
        assert_eq!((body.as_slice(), calls), (&b"<ok/>"[..], 3), "only the answer of the try that worked");
        let mut calls = 0;
        let err = with_retries("u", Duration::ZERO, |_| {
            calls += 1;
            Err(Failure::Other("connection reset".into()))
        })
        .unwrap_err();
        assert_eq!(calls, ATTEMPTS);
        assert!(err.to_string().contains("connection reset") && err.to_string().contains("u"), "{err}");
        let mut calls = 0;
        assert!(
            with_retries("u", Duration::ZERO, |_| {
                calls += 1;
                Err(Failure::TooBig)
            })
            .is_err()
        );
        assert_eq!(calls, 1, "a list that is too big stays too big");
    }

    #[test]
    fn curl_saying_the_answer_is_too_big_is_not_retried_and_only_a_clean_exit_is_an_answer() {
        let is_too_big = |r: Result<Vec<u8>, Failure>| matches!(r, Err(Failure::TooBig));
        // Over the limit while reading, or curl's own refusal before any byte was written.
        assert!(is_too_big(judge(Ok(None), None, "")));
        assert!(is_too_big(judge(Ok(Some(Vec::new())), Some(CURL_FILESIZE_EXCEEDED), "")));
        // A clean exit is the answer; any other exit, or a signal, is a failure worth another try.
        assert!(matches!(judge(Ok(Some(b"<x/>".to_vec())), Some(0), ""), Ok(body) if body == b"<x/>"));
        assert!(
            matches!(judge(Ok(Some(Vec::new())), Some(6), " Could not resolve host \n"), Err(Failure::Other(m)) if m == "Could not resolve host")
        );
        assert!(matches!(judge(Ok(Some(b"partial".to_vec())), None, ""), Err(Failure::Other(_))));
        assert!(matches!(judge(Err(std::io::Error::other("boom")), Some(0), ""), Err(Failure::Other(m)) if m.contains("boom")));
    }

    #[test]
    fn a_list_is_identified_by_its_sequence_number_and_issue_date() {
        let list = "<TrustServiceStatusList><SchemeInformation><TSLSequenceNumber>42</TSLSequenceNumber>\
                    <ListIssueDateTime>2026-10-01T00:00:00Z</ListIssueDateTime></SchemeInformation></TrustServiceStatusList>";
        assert_eq!(list_edition(list), "sequence 42, issued 2026-10-01T00:00:00Z");
        // A list that says neither is still read; one that is not XML says so instead of failing.
        assert_eq!(list_edition("<TrustServiceStatusList/>"), "sequence not stated, issued not stated");
        assert_eq!(list_edition("not xml"), "edition unreadable");
    }

    #[test]
    fn an_answer_is_read_only_up_to_the_limit() {
        assert_eq!(read_bounded(&b"abc"[..], 3).unwrap(), Some(b"abc".to_vec()));
        assert_eq!(read_bounded(&b""[..], 3).unwrap(), Some(Vec::new()));
        assert_eq!(read_bounded(&b"abcd"[..], 3).unwrap(), None);
        // Endless input is cut off at the limit, not buffered.
        assert_eq!(read_bounded(std::io::repeat(b'x'), 1000).unwrap(), None);
    }

    #[test]
    fn only_granted_qualified_cas_that_issue_for_documents_are_collected() {
        let list = list_of(&[
            service("Signatures CA", "CA/QC", "granted", &["ForeSignatures"], &cert(1).0),
            // A QWAC CA does not vouch for people who sign documents.
            service("Web CA", "CA/QC", "granted", &["ForWebSiteAuthentication"], &cert(2).0),
            service("Root web CA", "CA/QC", "granted", &["RootCA-QC", "ForWebSiteAuthentication"], &cert(3).0),
            // One that issues for web sites and for seals, or says nothing, still does.
            service("Seals CA", "CA/QC", "granted", &["ForWebSiteAuthentication", "ForeSeals"], &cert(4).0),
            service("National CA", "CA/QC", "recognisedatnationallevel", &[], &cert(5).0),
            service("Withdrawn CA", "CA/QC", "withdrawn", &["ForeSignatures"], &cert(6).0),
            service("Time stamps", "TSA/QTST", "granted", &[], &cert(7).0),
        ]);
        assert_eq!(qualified_cas(&list).unwrap(), vec![cert(1).1, cert(4).1, cert(5).1]);
    }

    #[test]
    fn a_certificate_that_cannot_be_read_fails_the_list_naming_the_service() {
        let variants: Vec<(&str, String)> = vec![
            ("one character", "A".into()),
            ("a stray character", "MAMC*QE=".into()),
            ("padding in the middle", "MA=MCAQE".into()),
            ("non-zero trailing bits", "MAMCAQF=".into()),
            ("nothing", String::new()),
            ("not a SEQUENCE", ENCODER.encode([1, 2, 3, 4])),
            ("a byte after the SEQUENCE", ENCODER.encode([0x30, 3, 2, 1, 5, 0])),
            ("a SEQUENCE cut short", ENCODER.encode([0x30, 3, 2, 1])),
            ("a long length that fits the short form", ENCODER.encode([0x30, 0x81, 3, 2, 1, 5])),
            ("a length with a leading zero", ENCODER.encode([0x30, 0x82, 0, 3, 2, 1, 5])),
        ];
        for (what, text) in &variants {
            let list = list_of(&[service("Fine CA", "CA/QC", "granted", &[], &cert(1).0), service("Broken CA", "CA/QC", "granted", &[], text)]);
            let err = format!("{:#}", qualified_cas(&list).expect_err(what));
            assert!(err.contains("\"Broken CA\""), "{what}: {err}");
        }
        // An element with no text at all is the same as nothing.
        let empty_element =
            list_of(&[service("Broken CA", "CA/QC", "granted", &[], "")]).replace("<X509Certificate></X509Certificate>", "<X509Certificate/>");
        assert!(empty_element.contains("<X509Certificate/>"));
        assert!(format!("{:#}", qualified_cas(&empty_element).unwrap_err()).contains("\"Broken CA\""));
        // A service nobody collects may carry what it likes.
        let list = list_of(&[
            service("Web CA", "CA/QC", "granted", &["ForWebSiteAuthentication"], "A"),
            service("Withdrawn", "CA/QC", "withdrawn", &[], "A"),
        ]);
        assert_eq!(qualified_cas(&list).unwrap(), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn a_service_counts_only_through_its_current_entry() {
        // The `ServiceInformation` of a service, without the `TSPService` around it.
        let entry = |name: &str, status: &str, cert: &str| {
            let s = service(name, "CA/QC", status, &["ForeSignatures"], cert);
            s.replace("<TSPService>", "").replace("</TSPService>", "")
        };
        // Withdrawn today. Its history holds a granted period written the way the lists write it
        // (a `ServiceHistoryInstance`, which may even carry a certificate), and, as no list does but
        // the schema doesn't forbid, a whole `ServiceInformation` in `ServiceHistory`.
        let history = format!(
            "<ServiceHistory>{}<ServiceHistoryInstance><ServiceTypeIdentifier>http://uri.etsi.org/TrstSvc/Svctype/CA/QC</ServiceTypeIdentifier>\
             <ServiceDigitalIdentity><DigitalId><X509Certificate>{}</X509Certificate></DigitalId></ServiceDigitalIdentity>\
             <ServiceStatus>http://uri.etsi.org/TrstSvc/TrustedList/Svcstatus/granted</ServiceStatus></ServiceHistoryInstance></ServiceHistory>",
            entry("Old period", "granted", &cert(2).0),
            cert(3).0
        );
        let withdrawn = service("Withdrawn CA", "CA/QC", "withdrawn", &["ForeSignatures"], &cert(1).0)
            .replace("</TSPService>", &format!("{history}</TSPService>"));
        // Granted today, with a certificate in an extension: only its digital identity names one.
        let granted = service("Granted CA", "CA/QC", "granted", &["ForeSignatures"], &cert(4).0).replace(
            "</ServiceInformationExtensions>",
            &format!("<Extension><X509Certificate>{}</X509Certificate></Extension></ServiceInformationExtensions>", cert(5).0),
        );
        // The same certificate under a granted and a withdrawn current entry: the granted one vouches.
        let list = list_of(&[
            withdrawn,
            granted,
            service("Twice, granted", "CA/QC", "granted", &["ForeSignatures"], &cert(6).0),
            service("Twice, withdrawn", "CA/QC", "withdrawn", &["ForeSignatures"], &cert(6).0),
        ]);
        assert_eq!(qualified_cas(&list).unwrap(), vec![cert(4).1, cert(6).1]);
    }

    #[test]
    fn line_breaks_and_missing_padding_are_fine() {
        let want = cert(5).1;
        for text in ["MAMCAQU=", "MAMCAQU", "  MAMC\n  AQU=\n", "MAMC\r\nAQU"] {
            assert_eq!(decode_certificate(text).unwrap(), want, "{text:?}");
        }
        // A long length in its shortest long form.
        let mut long = vec![0x30, 0x81, 200];
        long.extend([0u8; 200]);
        assert_eq!(decode_certificate(&ENCODER.encode(&long)).unwrap(), long);
    }

    #[test]
    fn what_is_one_der_sequence() {
        let sequence = |len_bytes: &[u8], body: usize| [&[0x30][..], len_bytes, &vec![0; body]].concat();
        assert!(is_der_sequence(&sequence(&[0], 0)));
        assert!(is_der_sequence(&sequence(&[0x7f], 0x7f)));
        assert!(is_der_sequence(&sequence(&[0x81, 0x80], 0x80)));
        assert!(is_der_sequence(&sequence(&[0x82, 0x01, 0x00], 0x100)));
        for (what, der) in [
            ("empty", vec![]),
            ("a tag only", vec![0x30]),
            ("another tag", vec![0x31, 0]),
            ("short of its length", sequence(&[5], 4)),
            ("past its length", sequence(&[5], 6)),
            ("indefinite length", vec![0x30, 0x80, 0, 0]),
            ("a length of lengths too long", vec![0x30, 0x85, 0, 0, 0, 0, 1, 0]),
            ("a length cut off", vec![0x30, 0x82, 1]),
            ("non-minimal: fits the short form", sequence(&[0x81, 0x7f], 0x7f)),
            ("non-minimal: leading zero", sequence(&[0x82, 0, 0x80], 0x80)),
        ] {
            assert!(!is_der_sequence(&der), "{what}");
        }
    }

    #[test]
    fn the_uk_list_is_left_out_by_its_territory_not_its_address() {
        let pointer = |territory: &str, url: &str, mime: &str| {
            format!(
                "<OtherTSLPointer><TSLLocation>{url}</TSLLocation><AdditionalInformation>\
                 <OtherInformation><SchemeTerritory>{territory}</SchemeTerritory></OtherInformation>\
                 <OtherInformation><MimeType>{mime}</MimeType></OtherInformation></AdditionalInformation></OtherTSLPointer>"
            )
        };
        let lotl = format!(
            "<TrustServiceStatusList>{}</TrustServiceStatusList>",
            [
                pointer("DE", "https://tl.example/de.xml", TSL_XML),
                pointer("", "https://tl.example/no-territory.xml", TSL_XML),
                pointer("UK", "https://tl.example/a-new-address-for-the-uk.xml", TSL_XML),
                pointer("EU", "https://ec.example/eu-lotl.xml", TSL_XML),
                pointer("FR", "https://tl.example/fr.pdf", "application/pdf"),
            ]
            .concat()
        );
        let lists = national_lists(&lotl).unwrap();
        let located = |territory: &str, url: &str| (territory.to_string(), url.to_string());
        // A pointer that names no territory is still a list, just one that can't be left out.
        assert_eq!(lists, vec![located("DE", "https://tl.example/de.xml"), located("", "https://tl.example/no-territory.xml")]);
    }

    #[test]
    fn a_list_left_out_on_request_is_not_fetched_and_an_unknown_code_is_refused() {
        let list = |territory: &str| (territory.to_string(), format!("https://tl.example/{territory}.xml"));
        let skip = |codes: &[&str]| codes.iter().map(|c| c.to_string()).collect::<BTreeSet<_>>();
        let lists = vec![list("DE"), list("SK"), list("CY"), list("")];
        // Nothing asked for: every list is kept, nothing is reported as left out.
        let (kept, skipped) = select(lists.clone(), &skip(&[])).unwrap();
        assert_eq!((kept.len(), skipped), (4, Vec::<String>::new()));
        // A list asked for is not among those to fetch, and is named in sorted order.
        let (kept, skipped) = select(lists.clone(), &skip(&["SK", "CY"])).unwrap();
        assert_eq!(kept, vec![list("DE"), list("")]);
        assert_eq!(skipped, ["CY", "SK"]);
        // A code that matches nothing (Greece is EL) is an error that says which there are.
        let err = select(lists, &skip(&["GR", "SK"])).unwrap_err().to_string();
        assert!(err.contains("GR") && err.contains("CY, DE, SK"), "{err}");
    }

    #[test]
    fn the_command_line_takes_out_and_skip_in_any_order_and_refuses_the_rest() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (out, skip) = options(&args(&["--skip", "sk, cy", "--out", "x.der", "--skip", "DE"])).unwrap();
        assert_eq!((out, skip.into_iter().collect::<Vec<_>>()), (PathBuf::from("x.der"), ["CY", "DE", "SK"].map(String::from).to_vec()));
        let (out, skip) = options(&[]).unwrap();
        assert!(out.ends_with(OUT) && skip.is_empty());
        for bad in [&["--skip"][..], &["--skip", ""], &["--skip", "SK,,CY"], &["--out", "a", "--out", "b"], &["--force", "x"], &["x.der"]] {
            let err = options(&args(bad)).unwrap_err().to_string();
            assert!(err.starts_with("usage:"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn lists_are_only_fetched_over_https() {
        assert_eq!(https("http://tl.nbu.gov.sk/kca/tsl/tsl.xml"), "https://tl.nbu.gov.sk/kca/tsl/tsl.xml");
        assert_eq!(https("https://tsl.belgium.be/tsl-be.xml"), "https://tsl.belgium.be/tsl-be.xml");
        // Only the scheme is touched.
        assert_eq!(https("http://a.example/x?u=http://b"), "https://a.example/x?u=http://b");
    }
}
