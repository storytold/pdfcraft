//! The Certificate Viewer dialog: the chain as a tree, and the selected certificate's tabs.

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, CollectionEvent, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::SelectableText;

use super::panel::{CertTab, CertViewer, hex, key_usage};
use super::{Certificate, PdfCraftApp, sign};
use pdfcraft_engine::TrustStore;
use sign::pdf::TrustSource;

/// Opens the viewer on `chain` (the signer first), with the signer selected. `doc_timestamp` marks the chain of a
/// document timestamp.
pub(crate) fn open(app: &mut PdfCraftApp, chain: Vec<Certificate>, doc_timestamp: bool) {
    app.cert_viewer = Some(CertViewer { chain, doc_timestamp, selected: 0, tab: CertTab::Summary });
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

/// What the Trust tab says about the selected certificate.
#[derive(Debug, PartialEq, Eq)]
enum TrustNote {
    /// In the user's own list.
    Own,
    /// In the named trust list the user loaded.
    Listed(String),
    /// Not trusted itself, but a certificate above it in the chain is, from the user's own list.
    Above,
    /// Not trusted itself, but a certificate above it in the chain is in the named trust list the user loaded.
    AboveListed(String),
    Untrusted,
}

/// The note for `chain[selected]` against everything signature validation anchors on. Only the entries above the
/// selection count: a trusted certificate below it vouches for nothing here, and the nearest trusted one above names
/// the source. A document timestamp's chain is judged
/// against the user's own certificates alone, as validation does: loaded lists never vouch for a time-stamp authority.
fn trust_note(store: &TrustStore, chain: &[Certificate], selected: usize, timestamp: bool) -> TrustNote {
    let Some(c) = chain.get(selected) else { return TrustNote::Untrusted };
    let source = |c: &Certificate| match store.source_of(c) {
        Some(TrustSource::List(_)) if timestamp => None,
        s => s,
    };
    match source(c) {
        Some(TrustSource::User) => TrustNote::Own,
        Some(TrustSource::List(name)) => TrustNote::Listed(name),
        None => match chain.get(selected + 1..).unwrap_or_default().iter().find_map(source) {
            Some(TrustSource::User) => TrustNote::Above,
            Some(TrustSource::List(name)) => TrustNote::AboveListed(name),
            None => TrustNote::Untrusted,
        },
    }
}

/// The viewer's content: the chain beside the selected certificate's tabs. A request to trust the selected
/// certificate goes to `trust`.
fn body(ui: &mut egui::Ui, v: &mut CertViewer, trusted: &TrustStore, trust: &mut Option<Certificate>) {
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
                    let note = trust_note(trusted, &v.chain, v.selected, v.doc_timestamp);
                    Text::new(match &note {
                        TrustNote::Own => tl!("This certificate is in your list of trusted certificates.").to_string(),
                        TrustNote::Listed(name) => {
                            crate::i18n::fmt(tl!("This certificate is trusted by the trust list “{name}”."), &[("name", name)])
                        }
                        TrustNote::Above => tl!("This certificate is trusted through a certificate above it in the chain.").to_string(),
                        TrustNote::AboveListed(name) => crate::i18n::fmt(
                            tl!("This certificate is trusted through a certificate above it in the chain, which the trust list “{name}” holds."),
                            &[("name", name)],
                        ),
                        TrustNote::Untrusted => tl!("This certificate is not trusted. Signatures made with it show an unknown identity.").to_string(),
                    })
                    .show(ui);
                    if matches!(note, TrustNote::Above | TrustNote::Untrusted) && Button::new(tl!("Add to Trusted Certificates")).show(ui).clicked() {
                        *trust = Some(c.clone());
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
    let trusted = app.session.trust_store();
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
    if let Some(c) = trust {
        app.trust_certificate(c);
    }
    if let Some(c) = export {
        app.export_certificate(&c);
    }
    if close {
        app.cert_viewer = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sign::trust::TrustList;

    fn cert(cn: &str) -> Certificate {
        let key = sign::keys::PrivateKey::generate_p256().expect("key");
        Certificate::self_signed(&sign::Name::build(cn, "", "", "", ""), &key, sign::Time::from_unix(1_700_000_000), 1, &[1]).expect("certificate")
    }

    #[test]
    fn the_trust_tab_follows_the_anchors_validation_uses() {
        let (signer, ca, root) = (cert("signer"), cert("ca"), cert("root"));
        let chain = [signer.clone(), ca.clone(), root.clone()];
        let mut store = TrustStore::default();
        assert_eq!(trust_note(&store, &chain, 0, false), TrustNote::Untrusted);
        // A loaded list that holds the root vouches for the root, and, by name, for what is below it.
        store.add_list(TrustList { name: "EU".into(), certs: std::sync::Arc::new(vec![root]) });
        assert_eq!(trust_note(&store, &chain, 2, false), TrustNote::Listed("EU".into()));
        assert_eq!(trust_note(&store, &chain, 0, false), TrustNote::AboveListed("EU".into()));
        // ...but never for a time-stamp authority: its row stays untrusted, so the Add button shows.
        assert_eq!(trust_note(&store, &chain, 2, true), TrustNote::Untrusted);
        assert_eq!(trust_note(&store, &chain, 0, true), TrustNote::Untrusted);
        // The nearest trusted certificate above names the source: the user's own CA, here.
        store.certs.push(ca);
        assert_eq!(trust_note(&store, &chain, 0, false), TrustNote::Above);
        store.certs.clear();
        // A trusted signer below the selection vouches for nothing above it.
        store.certs.push(signer);
        assert_eq!(trust_note(&store, &chain, 0, false), TrustNote::Own);
        assert_eq!(trust_note(&store, &chain[..2], 1, false), TrustNote::Untrusted);
    }
}
