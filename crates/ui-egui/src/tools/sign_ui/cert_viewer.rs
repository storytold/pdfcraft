//! The Certificate Viewer dialog: the chain as a tree, and the selected certificate's tabs.

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, CollectionEvent, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::SelectableText;

use super::panel::{CertTab, CertViewer, hex, key_usage};
use super::{Certificate, PdfCraftApp, sign};

/// Opens the viewer on `chain` (the signer first), with the signer selected.
pub(crate) fn open(app: &mut PdfCraftApp, chain: Vec<Certificate>) {
    app.cert_viewer = Some(CertViewer { chain, selected: 0, tab: CertTab::Summary });
}

/// The chain as a tree, root first: the entry at `at` is the certificate `len - 1 - at` of the chain, `at` levels
/// below the root, and every group is open.
struct Chain {
    len: usize,
}

impl DisplayOrder<usize> for Chain {
    fn len(&self) -> usize {
        self.len
    }

    fn key(&self, at: usize) -> usize {
        self.len - 1 - at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.len).then(|| self.len - 1 - key)
    }

    fn depth(&self, at: usize) -> usize {
        at
    }

    fn has_children(&self, at: usize) -> bool {
        at + 1 < self.len
    }

    fn open(&self, _at: usize) -> bool {
        true
    }
}

impl ItemSource<usize> for Chain {}

/// The tabs, in order.
struct Tabs;

const TABS: [CertTab; 3] = [CertTab::Summary, CertTab::Details, CertTab::Trust];

impl DisplayOrder<CertTab> for Tabs {
    fn len(&self) -> usize {
        TABS.len()
    }

    fn key(&self, at: usize) -> CertTab {
        TABS[at]
    }
}

impl ItemSource<CertTab> for Tabs {}

fn tab_label(tab: CertTab) -> &'static str {
    match tab {
        CertTab::Summary => tl!("Summary"),
        CertTab::Details => tl!("Details"),
        CertTab::Trust => tl!("Trust"),
    }
}

/// The name and value rows of the Summary and Details tabs.
fn rows(tab: CertTab, c: &Certificate) -> Vec<(&'static str, String)> {
    match tab {
        CertTab::Summary => vec![
            ("Issued to", c.subject.display()),
            ("Issued by", c.issuer.display()),
            ("Valid from", c.not_before.to_string()),
            ("Valid to", c.not_after.to_string()),
            ("Intended usage", c.key_usage.map(key_usage).unwrap_or_else(|| tl!("Any").to_string())),
        ],
        CertTab::Details => vec![
            ("Version", "3".into()),
            ("Serial number", c.serial_hex()),
            ("Issuer", c.issuer.display()),
            ("Subject", c.subject.display()),
            ("Validity starts", c.not_before.to_string()),
            ("Validity ends", c.not_after.to_string()),
            ("Public key", c.public_key.describe()),
            ("Basic constraints", tl!(if c.is_ca { "Certificate authority" } else { "End entity" }).to_string()),
            ("Key usage", c.key_usage.map(key_usage).unwrap_or_else(|| tl!("Not present").to_string())),
            ("Self-signed", if c.is_self_signed() { tl!("Yes").to_string() } else { tl!("No").to_string() }),
            ("SHA-1 digest", hex(&sign::keys::DigestAlg::Sha1.digest(&[&c.raw]))),
            ("SHA-256 digest", hex(&sign::keys::DigestAlg::Sha256.digest(&[&c.raw]))),
        ],
        CertTab::Trust => Vec::new(),
    }
}

/// What the Trust tab asks to trust the selected certificate as.
enum CertTrust {
    /// Signatures made with exactly this certificate, and nothing else (#6758).
    Signer(Certificate),
    /// A root: it vouches for every certificate it may issue.
    Root(Certificate),
    /// The timestamps signed with it, and nothing else (#6786).
    Tsa(Certificate),
}

/// The viewer's content: the chain beside the selected certificate's tabs. A request to trust the selected
/// certificate goes to `trust`.
fn body(ui: &mut egui::Ui, v: &mut CertViewer, trusted: &pdfcraft_engine::TrustStore, trust: &mut Option<CertTrust>) {
    Text::new(tl!("This dialog shows the details of a certificate and its chain.")).show(ui);
    Row::new().show(ui, |ui, _| {
        let len = v.chain.len();
        let mut selection = Selection::single(v.selected);
        let out = List::<usize>::new(tl!("Certificate chain"))
            .tree(true)
            .select(SelectMode::Single)
            .natural_height(true)
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &Chain { len }, &mut |key, _| {
                let name = v.chain.get(*key).map(Certificate::display_name).unwrap_or_default();
                let row = ListRow::new(name).depth(len - 1 - key);
                if *key > 0 { row.group(true) } else { row }
            });
        for event in &out.events {
            if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                && let Some(key) = keys.last()
            {
                v.selected = *key;
            }
        }
        let Some(c) = v.chain.get(v.selected).cloned() else { return };
        Stack::new().show(ui, |ui, _| {
            let out = TabStrip::new(tl!("Certificate details"))
                .kind(TabKind::Text)
                .shown(v.tab)
                .show_items(ui, &Tabs, &mut |tab, _| Tab::new(tab_label(*tab)));
            for event in out.response.events {
                if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                    && let Some(tab) = keys.into_iter().last()
                {
                    v.tab = tab;
                }
            }
            match v.tab {
                CertTab::Trust => {
                    let root = trusted.certs.iter().any(|x| x.raw == c.raw);
                    let signer = trusted.signers.iter().any(|x| x.raw == c.raw);
                    let tsa = trusted.tsas.iter().any(|x| x.raw == c.raw);
                    // Trust through the chain comes from an issuer above the certificate (the chain
                    // lists the signer first), never one it issued, that anchors signers as
                    // validation reads them: a root of the user's own or of a loaded trust list.
                    let anchored = v.chain.iter().skip(v.selected + 1).any(|x| trusted.source_of(x).is_some());
                    // An entry the certificate can't be used for (one added by `sign_trust`, or an old
                    // root migrated as a signer) trusts nothing, so the tab says so rather than that it
                    // is trusted.
                    let (can_sign, can_stamp) = (c.signing_problem().is_none(), c.may_timestamp());
                    Text::new(if root {
                        tl!("This certificate is in your list of trusted certificates.")
                    } else if signer && can_sign {
                        tl!("You trust signatures made with this certificate. It does not vouch for any other certificate.")
                    } else if signer {
                        tl!("This certificate is in your trusted signers, but it can't be used to sign documents, so no signature made with it is trusted.")
                    } else if tsa && can_stamp && can_sign && anchored {
                        // The timestamp entry grants no signer trust, but a root above it in the
                        // chain does: say both, not that it is untrusted as a signer (#6788 review).
                        tl!("You trust timestamps made with this certificate. Its signatures are trusted through a certificate above it in the chain.")
                    } else if tsa && can_stamp {
                        tl!("You trust timestamps made with this certificate. It is not trusted as a signer and does not vouch for any other certificate.")
                    } else if tsa {
                        tl!("This certificate is in your trusted timestamp authorities, but it can't be used for time stamping, so no timestamp made with it is trusted.")
                    } else if anchored {
                        tl!("This certificate is trusted through a certificate above it in the chain.")
                    } else {
                        tl!("This certificate is not trusted. Signatures made with it show an unknown identity.")
                    })
                    .show(ui);
                    // A signer can be trusted for timestamps too; the sentence above names only the
                    // first, and with both the button below is gone, so say the second as well.
                    if !root && signer && tsa {
                        Text::new(if can_stamp {
                            tl!("You also trust timestamps made with this certificate.")
                        } else {
                            tl!("It is also in your trusted timestamp authorities, but it can't be used for time stamping, so no timestamp made with it is trusted.")
                        })
                        .show(ui);
                    }
                    // Trusting as a signer is offered only for a certificate that may sign
                    // documents: for any other (an issuing authority, a timestamp authority) the
                    // entry would change no verdict.
                    if !root && !signer && can_sign && Button::new(tl!("Add to Trusted Certificates")).show(ui).clicked() {
                        *trust = Some(CertTrust::Signer(c.clone()));
                    }
                    // Trusting an authority's timestamps is its own choice too (#6786), offered
                    // for a certificate issued for time stamping.
                    if !root && !tsa && can_stamp {
                        Text::new(tl!(
                            "Trusting this certificate for timestamps makes the times it stamps trusted, so signatures it timestamped are judged at that time. It does not make it a trusted signer or vouch for other certificates."
                        ))
                        .shade(Shade::Muted)
                        .show(ui);
                        if Button::new(tl!("Trust for Timestamps")).show(ui).clicked() {
                            *trust = Some(CertTrust::Tsa(c.clone()));
                        }
                    }
                    // Trusting a certificate as a root is its own choice, made after reading what it
                    // implies (#6758), and offered only where it means something: one that may issue.
                    if !root && c.may_issue() {
                        Text::new(tl!(
                            "Trusting this certificate as a root also trusts every certificate it issues: signatures made with any of them show as valid, whatever name they carry. Do this only for an authority you know and expect to issue certificates."
                        ))
                        .shade(Shade::Muted)
                        .show(ui);
                        if Button::new(tl!("Trust as a Root Certificate")).show(ui).clicked() {
                            *trust = Some(CertTrust::Root(c.clone()));
                        }
                    }
                }
                tab => {
                    for (key, value) in rows(tab, &c) {
                        let name: Label = tl_ctx!("certificate", key).into();
                        Field::new(name.clone()).show(ui, |ui, _| {
                            SelectableText::new(name.clone(), &value).multiline().show(ui);
                        });
                    }
                }
            }
        });
    });
}

/// Shows the Certificate Viewer while the app holds one. Export… keeps it open; OK, Escape and the close action
/// drop it.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    // Borrowed, not cloned: the store holds every certificate of every loaded trust list, and the
    // viewer is drawn every frame.
    let trusted = app.session.trust();
    let Some(v) = app.cert_viewer.as_mut() else { return };
    v.selected = v.selected.min(v.chain.len().saturating_sub(1));
    let mut trust = None;
    // The viewer is open while `app.cert_viewer` holds it. Without this binding the dialog keeps its own open
    // state, which stays closed after the first dismissal and swallows every later "Show certificate…".
    let mut open = true;
    let shown = Dialog::new(tl!("Certificate Viewer"))
        .opened(Bind::bound(&mut open))
        .buttons([FooterButton::new(tl!("Export…"), DialogRole::Other).stays_open(true), FooterButton::new(tl!("OK"), DialogRole::Accept)])
        .show(ui, |ui, _| body(ui, v, trusted, &mut trust));
    let export = if shown.output.picked == Some(0) { v.chain.get(v.selected).cloned() } else { None };
    let close = shown.output.closed.is_some();
    match trust {
        Some(CertTrust::Signer(c)) => app.trust_signer(c),
        Some(CertTrust::Root(c)) => app.trust_root(c),
        Some(CertTrust::Tsa(c)) => app.trust_tsa(c),
        None => {}
    }
    if let Some(c) = export {
        app.export_certificate(&c);
    }
    if close {
        app.cert_viewer = None;
    }
}
