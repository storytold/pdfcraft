//! The Signatures panel's one-click "Add to trusted certificates" must store the signer shown in
//! the row, not the chain top the document embedded in the CMS (audit v3-098). Signing with a
//! certificate whose CMS carries its issuer chain gives a signature whose `chain.last()` (the
//! self-signed root) differs from its `certificate` (the signer); the click must trust the signer.

use crate::support;
use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::SignatureStatus;
use pdfcraft_ui_egui::settings::{PdfCraftSettings, import_json};
use pdfcraft_ui_egui::{PdfCraftApp, SignStep};

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj
4 0 obj << /Length 45 >> stream
BT /F1 14 Tf 20 150 Td (Please sign below) Tj ET
endstream endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn dir() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("pdfcraft-trust-signer-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(dir: std::path::PathBuf) -> Harness<'static, PdfCraftApp> {
    // The signed copy is saved where the pick answers: the test's own folder.
    let files =
        std::sync::Arc::new(craft::host::ScriptedFiles::answering((0..4).map(|_| craft::host::Picked::Paths(vec![dir.join("contract_signed.pdf")]))));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::app_with_files(files);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "contract.pdf", None, FIXTURE.to_vec()).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app
        }
    });
    h.run_steps(6);
    h
}

/// One click trusts the signer the row shows, and as a signer only: never the root the document embeds, and never as a
/// root.
#[test]
fn one_click_trust_stores_the_displayed_signer_not_the_embedded_root() {
    let dir = dir();
    let mut h = harness(dir);
    // Sign with chain.p12, whose CMS embeds the signer's issuer chain (signer + self-signed root).
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/chain.p12");
    let id = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap();
    let entry = h.state_mut().add_digital_id(p12, &id.certificate);
    h.start_signing(0, None, None, None);
    {
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        d.selected = Some(entry);
        d.step = SignStep::SignAs;
        d.password = "test".into();
    }
    h.run_steps(2);
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);

    // The signature validates as Unknown and carries a two-certificate chain whose top (the root)
    // is a different certificate from the displayed signer.
    let (signer, root) = {
        let s = h.state();
        let sig = s.session.get(s.views[0].id).unwrap().signatures.iter().find(|x| x.signed).cloned().expect("a signed field");
        assert_eq!(sig.status, SignatureStatus::Unknown, "untrusted before the click");
        assert_eq!(sig.chain.len(), 2, "the CMS embeds the signer and its root: {:?}", sig.chain.len());
        let signer = sig.certificate.clone().expect("a signer certificate");
        let root = sig.chain.last().cloned().expect("a chain top");
        assert_ne!(signer.raw, root.raw, "the embedded chain top must differ from the signer for this test to be meaningful");
        (signer, root)
    };

    // Open the signature row (a click picks it, Right opens a tree row) and use the one-click trust button.
    h.query_all_by(|n| n.role() == egui::accesskit::Role::TreeItem && n.label().is_some_and(|l| l.contains("Signed by")))
        .next()
        .expect("the signature's row")
        .click();
    h.run_steps(1);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    h.get_by_label("Add to trusted certificates").click();
    h.run_steps(3);

    // The trust store holds exactly the displayed signer, never the document-supplied root, and
    // holds it as a signer only: one click makes no certificate a root that vouches for what it
    // issues (#6758).
    let session = &h.state().session;
    let trusted = session.trusted_signers().to_vec();
    assert!(trusted.iter().any(|c| c.raw == signer.raw), "the displayed signer should be trusted");
    assert!(!trusted.iter().any(|c| c.raw == root.raw), "the embedded root must not be trusted by the one-click action");
    assert!(session.trusted_certificates().is_empty(), "one click trusts no root");
    let sig = session.get(h.state().views[0].id).unwrap().signatures.iter().find(|x| x.signed).cloned().unwrap();
    assert_eq!(sig.status, SignatureStatus::Valid, "the trusted signer's own signature is valid");
}

/// The certificate in `name` under the sign crate's test data.
fn cert(name: &str) -> pdfcraft_engine::sign::Certificate {
    let p12 = format!("{}/../sign/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap().certificate
}

fn raws(c: &[pdfcraft_engine::sign::Certificate]) -> Raws {
    c.iter().map(|c| c.raw.clone()).collect()
}

/// One trust list, as the DER bytes of each certificate.
type Raws = Vec<Vec<u8>>;

/// The user's three lists: roots, signers, timestamp authorities.
fn scopes(app: &PdfCraftApp) -> (Raws, Raws, Raws) {
    (raws(app.session.trusted_certificates()), raws(app.session.trusted_signers()), raws(app.session.trusted_tsas()))
}

fn app() -> PdfCraftApp {
    let mut app = crate::control::new_app();
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app
}

/// Releases before scoped trust (#6758) kept one `trusted` list of roots, in 0.23's `config.toml`
/// and in the older `app.ron`. From either source its entries become trusted signers, never roots,
/// and a timestamp authority's certificate, which cannot sign, becomes a trusted timestamp
/// authority, so its timestamps stay trusted time (#6774 review). Trust saved since keeps the three
/// scopes apart and no longer writes the old list.
#[test]
fn trust_from_older_settings_is_migrated_by_scope_and_scopes_persist() {
    let pem = pdfcraft_engine::sign::x509::to_pem;
    let (signer, root, tsa) = (cert("rsa-aes.p12"), cert("ec-p256.p12"), TestTsa::new().id.certificate);
    let migrated = (vec![], vec![signer.raw.clone()], vec![tsa.raw.clone()]);
    // 0.23's config.toml.
    let mut config = PdfCraftSettings::default();
    config.signature.trusted = Some(vec![pem(&signer), pem(&tsa)]);
    let mut old = app();
    old.apply_settings(&config);
    assert_eq!(scopes(&old), migrated, "config.toml: no old entry is a root");
    // The app.ron import.
    let ron = serde_json::json!({ "trusted": [pem(&signer), pem(&tsa)] }).to_string();
    let mut imported = app();
    imported.apply_settings(&import_json(&ron).0);
    assert_eq!(scopes(&imported), migrated, "app.ron: the same rule");

    old.trust_root(root.clone());
    let saved = old.settings_snapshot();
    assert_eq!(saved.signature.trusted, None, "the unscoped list is no longer written");
    let mut fresh = app();
    fresh.apply_settings(&saved);
    assert_eq!(scopes(&fresh), (vec![root.raw.clone()], vec![signer.raw.clone()], vec![tsa.raw.clone()]), "each scope persists apart");
}

/// Both forms in one file: the scoped lists this release wrote, and a `trusted` list a 0.23 build
/// wrote after a downgrade. Both are kept, the old entries migrated into the scoped lists, so
/// going back and forth loses no trust and makes no old entry a root (#6774 review).
#[test]
fn old_and_scoped_trust_in_one_file_are_merged() {
    let pem = pdfcraft_engine::sign::x509::to_pem;
    let (signer, root, later) = (cert("rsa-aes.p12"), cert("ec-p256.p12"), cert("ec-p384.p12"));
    let mut s = PdfCraftSettings::default();
    s.signature.trusted_roots = Some(vec![pem(&root)]);
    s.signature.trusted_signers = Some(vec![pem(&signer)]);
    s.signature.trusted = Some(vec![pem(&later), pem(&signer)]);
    let mut app = app();
    app.apply_settings(&s);
    assert_eq!(scopes(&app), (vec![root.raw.clone()], vec![signer.raw.clone(), later.raw.clone()], vec![]));
}

/// A scope the settings leave out keeps what the app trusts, as every other absent setting does;
/// a scope given as an empty list clears it, and old entries join the scopes as they then stand
/// (#6774 review).
#[test]
fn a_trust_scope_absent_from_settings_keeps_the_apps_trust() {
    let pem = pdfcraft_engine::sign::x509::to_pem;
    let (signer, root, later, tsa) = (cert("rsa-aes.p12"), cert("ec-p256.p12"), cert("ec-p384.p12"), TestTsa::new().id.certificate);
    let mut app = app();
    app.trust_root(root.clone());
    app.trust_signer(signer.clone());
    app.trust_tsa(tsa.clone());
    let mut s = PdfCraftSettings::default();
    s.signature.trusted_signers = Some(vec![pem(&later)]);
    app.apply_settings(&s);
    assert_eq!(scopes(&app), (vec![root.raw.clone()], vec![later.raw.clone()], vec![tsa.raw.clone()]), "only the signers are replaced");
    let mut s = PdfCraftSettings::default();
    s.signature.trusted_tsas = Some(Vec::new());
    s.signature.trusted = Some(vec![pem(&signer)]);
    app.apply_settings(&s);
    assert_eq!(scopes(&app), (vec![root.raw.clone()], vec![later.raw.clone(), signer.raw.clone()], vec![]), "cleared, and the old entry migrated");
}

/// `config.toml` keeps keys it doesn't know. The old `trusted` key is known and written as nothing,
/// so saving removes it from the file; a 0.23 build reading the file afterwards finds no old list
/// to trust as roots (#6774 review).
#[test]
fn saving_removes_the_old_trust_list_from_config_toml() {
    use craft::settings::{Location, OpenOptions, SettingsStore};
    let pem = pdfcraft_engine::sign::x509::to_pem;
    let dir = dir();
    let signer = cert("rsa-aes.p12");
    let open = || SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(dir.clone()))).0;
    let mut store = open();
    let mut old = PdfCraftSettings::default();
    old.signature.trusted = Some(vec![pem(&signer)]);
    store.set(old);
    store.flush().unwrap();
    let file = std::fs::read_to_string(dir.join("config.toml")).unwrap();
    let old_key = |text: &str| text.lines().any(|l| l.trim_start().starts_with("trusted =") || l.trim_start().starts_with("trusted="));
    assert!(old_key(&file), "the 0.23 form is written: {file}");

    let mut store = open();
    let mut current = app();
    current.apply_settings(store.get());
    store.set(current.settings_snapshot());
    store.flush().unwrap();
    let file = std::fs::read_to_string(dir.join("config.toml")).unwrap();
    assert!(!old_key(&file), "the old list is gone: {file}");
    assert!(file.contains("trusted_signers"), "{file}");
    let (again, _) = SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(dir.clone())));
    let mut reread = app();
    reread.apply_settings(again.get());
    assert_eq!(scopes(&reread).1, vec![signer.raw.clone()], "the signer is still trusted");
}

/// The extended key usages for time stamping and for signing (e-mail protection, which a document
/// signer's certificate may carry).
const TIME_STAMPING: &str = "1.3.6.1.5.5.7.3.8";
const EMAIL_PROTECTION: &str = "1.3.6.1.5.5.7.3.4";

/// An old root entry that can both stamp and sign documents keeps both uses when migrated: it
/// becomes a timestamp authority and a signer, so neither its timestamps nor its signatures lose
/// trust (#6788 pre-review). It still becomes no root.
#[test]
fn an_old_entry_that_can_stamp_and_sign_is_migrated_into_both_scopes() {
    let both = TestTsa::with_usages(&[TIME_STAMPING, EMAIL_PROTECTION]).id.certificate;
    assert!(both.may_timestamp() && both.signing_problem().is_none(), "the certificate can do both");
    let mut config = PdfCraftSettings::default();
    config.signature.trusted = Some(vec![pdfcraft_engine::sign::x509::to_pem(&both)]);
    let mut app = app();
    app.apply_settings(&config);
    let (roots, signers, tsas) = scopes(&app);
    assert!(roots.is_empty(), "no old entry is a root");
    assert!(signers.contains(&both.raw) && tsas.contains(&both.raw), "both scopes: {signers:?} {tsas:?}");
}

/// A deterministic timestamp authority: a self-signed certificate issued for time stamping alone,
/// answering RFC 3161 requests in-process at a fixed time.
struct TestTsa {
    id: pdfcraft_engine::sign::DigitalId,
    time: pdfcraft_engine::sign::Time,
}

impl TestTsa {
    fn new() -> Self {
        Self::with_usages(&[TIME_STAMPING])
    }

    /// The same, with the extended key usages `usages` (object identifiers).
    fn with_usages(usages: &[&str]) -> Self {
        use pdfcraft_engine::sign::{Certificate, DigitalId, Name, PrivateKey, Time, der};
        let key = PrivateKey::generate_p256().unwrap();
        let name = Name::build("Test TSA", "", "PdfCraft Tests", "", "US");
        let alg = key.preferred_digest();
        let sig_alg = key.signature_algorithm(alg);
        let from = Time { year: 2026, month: 10, day: 2, hour: 0, minute: 0, second: 0 };
        let until = Time { year: 2036, ..from };
        let usages: Vec<Vec<u8>> = usages.iter().map(|o| der::oid(o)).collect();
        let usages: Vec<&[u8]> = usages.iter().map(Vec::as_slice).collect();
        let eku = der::seq(&[&der::oid("2.5.29.37"), &der::boolean(true), &der::octets(&der::seq(&usages))]);
        let tbs = der::seq(&[
            &der::explicit(0, &der::int(2)),
            &der::uint(&[0x31]),
            &sig_alg,
            &name.raw,
            &der::seq(&[&from.encode(), &until.encode()]),
            &name.raw,
            &key.public_key().spki(),
            &der::explicit(3, &der::seq(&[&eku])),
        ]);
        let signature = key.sign(alg, &tbs).unwrap();
        let certificate = Certificate::parse(&der::seq(&[&tbs, &sig_alg, &der::bit_string(&signature)])).unwrap();
        let id = DigitalId { key, certificate, chain: Vec::new(), friendly_name: None };
        TestTsa { id, time: Time { year: 2026, month: 10, day: 6, hour: 12, minute: 0, second: 0 } }
    }
}

impl pdfcraft_engine::sign::TimestampAuthority for TestTsa {
    fn timestamp(&self, request: &[u8]) -> Result<Vec<u8>, pdfcraft_engine::sign::SignError> {
        use pdfcraft_engine::sign::timestamp;
        let q = timestamp::parse_request(request)?;
        timestamp::respond(
            timestamp::TimestampSigner {
                key: &self.id.key,
                certificate: &self.id.certificate,
                chain: &self.id.chain,
                digest: pdfcraft_engine::sign::DigestAlg::Sha256,
            },
            timestamp::TimestampIssuance { query: &q, policy: "1.2.3.4", generation_time: self.time, serial: 7 },
        )
    }
}

/// #6788 review: on a document timestamp, the one-click action trusts its authority for
/// timestamps. Trusted as a signer it would leave the timestamp Unknown (#6758).
#[test]
fn one_click_trust_on_a_document_timestamp_trusts_its_authority_for_timestamps() {
    let tsa = TestTsa::new();
    // A document timestamp is an incremental update, so the base file needs a cross-reference
    // table that the update can extend.
    let objs: [&str; 3] =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] >>"];
    let mut base = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(base.len());
        base.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = base.len();
    base.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        base.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    base.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let stamped = {
        let mut app = app();
        app.open_bytes(&egui::Context::default(), "contract.pdf", None, base).expect("opens");
        let id = app.views[0].id;
        app.session.timestamp_document(id, &tsa, "D:20261006120000Z".into()).expect("stamps").to_vec()
    };
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app();
        app.open_bytes(&egui::Context::default(), "stamped.pdf", None, stamped.clone()).expect("opens");
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app.choose_right_panel(Some(pdfcraft_ui_egui::RightPanel::Signatures));
        app
    });
    h.run_steps(6);
    let timestamp = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().signatures.iter().find(|x| x.doc_timestamp).cloned().expect("a document timestamp")
    };
    assert_eq!(timestamp(&h).status, SignatureStatus::Unknown, "untrusted before the click");

    // Open the timestamp's row (a click picks it, Right opens a tree row) and use the one-click trust button.
    h.query_all_by(|n| n.role() == egui::accesskit::Role::TreeItem && n.label().is_some_and(|l| l.contains("Signed by")))
        .next()
        .expect("the timestamp's row")
        .click();
    h.run_steps(1);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    assert!(h.query_by_label("Add to trusted certificates").is_none(), "a document timestamp offers no signer trust");
    h.get_by_label("Trust for timestamps").click();
    h.run_steps(3);

    let session = &h.state().session;
    assert_eq!(raws(session.trusted_tsas()), std::slice::from_ref(&tsa.id.certificate.raw), "trusted for timestamps");
    assert!(session.trusted_signers().is_empty(), "not as a signer");
    assert!(session.trusted_certificates().is_empty(), "not as a root");
    assert_eq!(timestamp(&h).status, SignatureStatus::Valid, "the timestamp is trusted time");
}
