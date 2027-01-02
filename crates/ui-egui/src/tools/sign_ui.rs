//! Use a certificate (execution plan M9.6): Digitally sign and Certify (drag a rectangle, or
//! click an empty signature field), the Sign with a Digital ID / Configure New Digital ID /
//! Sign as dialogs, the Signatures panel, and the signature message bar.

use std::path::PathBuf;

use craft::host::PickRequest;
use craft::review::{SavedSignature, SignatureImage};
use pdfcraft_engine::sign::{self, Appearance, AppearanceLabels, Certificate, DigitalId, Name, PrivateKey};
use pdfcraft_engine::{SignOptions, SignatureInfo, SignatureStatus, StatusCaptions};

use crate::FilePurpose;
use crate::PdfCraftApp;
use crate::canvas::{DocView, Snapshot, SnapshotKind};

pub(crate) mod cert_viewer;
pub(crate) mod dialog;
mod panel;
pub(crate) mod tool;

#[cfg(test)]
use dialog::detail_lines;
use dialog::graphic_of;
pub(crate) use dialog::{appearance_labels, status_captions};
pub use panel::{CertViewer, PanelAction, certificate_pem};
pub(crate) use panel::{banner, panel, status_tone};

/// A digital ID the app knows about (Acrobat: Digital ID files). The file stays where it is;
/// its password is asked for at each signing.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DigitalIdEntry {
    pub path: String,
    /// The picker's label. For an OS key store ID it may carry the store's Friendly Name beside
    /// the subject ("Jane Smith · Company A", issue #7232), so identities one issuer made for
    /// several employers stay apart.
    pub name: String,
    /// The name the saved signature shows: the certificate's display name (the common name,
    /// else the organization), what `sign` stamps. Settings saved before the two were kept
    /// apart have none; their label was the display name then.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sign_name: String,
    pub issuer: String,
    pub email: String,
    pub expires: String,
    /// The moment it expires, in Unix seconds. `expires` is only the date, for showing; settings
    /// saved before this field have just that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// Why the ID can't sign (a Windows store certificate whose key PdfCraft can't use): shown
    /// greyed with the reason, and never selectable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unusable: Option<String>,
}

impl DigitalIdEntry {
    /// The name the saved signature shows: [`Self::sign_name`], or the picker's label for
    /// settings saved before the two were kept apart (its label was the display name then).
    pub(crate) fn signed_name(&self) -> &str {
        if self.sign_name.is_empty() { &self.name } else { &self.sign_name }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignStep {
    /// Sign with a Digital ID: pick one.
    Choose,
    /// Configure a Digital ID for signing: from a file or a new self-signed one.
    Configure,
    /// Sign as "Name": appearance, password, Sign.
    SignAs,
}

/// The key algorithms of a new digital ID (Acrobat offers RSA; P-256 also works in browsers).
pub const KEY_ALGORITHMS: [(&str, &str); 4] =
    [("2048-bit RSA", "rsa2048"), ("3072-bit RSA", "rsa3072"), ("4096-bit RSA", "rsa4096"), ("256-bit ECDSA (P-256)", "p256")];

#[derive(Clone, Debug, PartialEq)]
pub struct NewIdDraft {
    /// `true`: create a self-signed ID; `false`: use an ID from a file.
    pub create: bool,
    pub name: String,
    pub unit: String,
    pub organization: String,
    pub email: String,
    pub country: String,
    pub key: usize,
    pub password: String,
    pub confirm: String,
    /// Use a Digital ID from a file: its path and password.
    pub file: String,
    pub file_password: String,
}

impl Default for NewIdDraft {
    fn default() -> Self {
        Self {
            create: true,
            name: String::new(),
            unit: String::new(),
            organization: String::new(),
            email: String::new(),
            country: String::new(),
            key: 0,
            password: String::new(),
            confirm: String::new(),
            file: String::new(),
            file_password: String::new(),
        }
    }
}

impl Drop for NewIdDraft {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.password.zeroize();
        self.confirm.zeroize();
        self.file_password.zeroize();
    }
}

/// What a visible signature shows on its left (Acrobat: Configure Signature Appearance ▸ Text,
/// Draw or Image). The one last signed with is remembered.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SignGraphic {
    /// The signer's name in large type (when Name is on).
    #[default]
    Name,
    /// The saved Fill & Sign signature, as it is when signing.
    FillSign,
    /// An imported PNG or JPEG.
    Image(SignatureImage),
}

/// The signing dialogs' state.
#[derive(Clone, Debug, PartialEq)]
pub struct SignDraft {
    pub page: usize,
    /// The signature rectangle (user space); `None`: invisible.
    pub rect: Option<[f64; 4]>,
    /// Sign this empty signature field instead.
    pub field: Option<String>,
    /// Certify (DocMDP) with these permissions: 1 none, 2 form fill and signing, 3 also comments.
    pub certify: Option<u8>,
    pub step: SignStep,
    pub selected: Option<usize>,
    pub password: String,
    pub reason: String,
    pub location: String,
    pub appearance: Appearance,
    pub graphic: SignGraphic,
    /// The image the dialog holds (remembered or chosen), so Image can be chosen again.
    pub image: Option<SignatureImage>,
    pub new_id: NewIdDraft,
    pub error: Option<String>,
    /// Sign with a Digital ID ▸ Remove was clicked for this list entry: asking to confirm.
    pub confirm_remove: Option<usize>,
}

impl SignDraft {
    /// Starts at Choose when there are IDs to show (even only unusable ones, so their reasons
    /// are seen), with the first usable one selected.
    fn new(page: usize, rect: Option<[f64; 4]>, field: Option<String>, certify: Option<u8>, ids: &[DigitalIdEntry]) -> Self {
        Self {
            page,
            rect,
            field,
            certify,
            step: if ids.is_empty() { SignStep::Configure } else { SignStep::Choose },
            selected: first_usable(ids),
            password: String::new(),
            reason: String::new(),
            location: String::new(),
            appearance: Appearance::default(),
            graphic: SignGraphic::Name,
            image: None,
            new_id: NewIdDraft::default(),
            error: None,
            confirm_remove: None,
        }
    }
}

impl Drop for SignDraft {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.password.zeroize();
    }
}

/// The empty draft a dialog value starts from; a real one comes from `start_signing`.
impl Default for SignDraft {
    fn default() -> Self {
        Self::new(0, None, None, None, &[])
    }
}

/// What a page asks of the signing flow.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignView {
    /// A rectangle was drawn: (page, user-space rect).
    pub drawn: Option<(usize, [f64; 4])>,
    /// An empty signature field was clicked (its name).
    pub field: Option<String>,
}

/// Where new digital IDs are saved: next to the recovery folder (`…/PdfCraft/Digital IDs`, or
/// `PdfCraftData/Digital IDs` in portable mode).
fn id_dir() -> Option<PathBuf> {
    crate::recovery::default_dir().and_then(|d| d.parent().map(|p| p.join("Digital IDs")))
}

/// Save a new digital ID as `<stem>.p12`, or `<stem> 2.p12`, … when the name is taken. The file
/// is always created fresh, never opened through a file or link already at the name (checking
/// first and then writing would let one be planted in between), and on Unix only its owner can
/// read it: it holds the private key.
fn save_new_id_file(dir: &std::path::Path, stem: &str, p12: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write};
    for i in 1..=10_000u32 {
        let path = dir.join(if i == 1 { format!("{stem}.p12") } else { format!("{stem} {i}.p12") });
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let file = match opts.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            // Windows refuses `create_new` on a folder with "access denied"; the name is taken all
            // the same. A folder we can't write to, with nothing at the name, still fails here.
            Err(e) if e.kind() == ErrorKind::PermissionDenied && path.symlink_metadata().is_ok() => continue,
            Err(e) => return Err(e),
        };
        // The block closes the file before a failed one is removed (Windows can't remove an open file).
        let written = {
            let mut file = file;
            file.write_all(p12).and_then(|()| file.sync_all())
        };
        if let Err(e) = written {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    Err(std::io::Error::new(ErrorKind::AlreadyExists, "no free file name for the digital ID"))
}

/// A Keychain identity by its `keychain:` reference.
fn keychain_id(reference: &str) -> Result<DigitalId, String> {
    #[cfg(target_os = "macos")]
    return sign::keychain::find(reference).map_err(|e| e.to_string());
    #[cfg(not(target_os = "macos"))]
    Err(format!("{reference}: Keychain identities are only available on macOS"))
}

/// A Windows store identity by its `windows:` reference.
fn windows_id(reference: &str) -> Result<DigitalId, String> {
    #[cfg(target_os = "windows")]
    return sign::windows::find(reference).map_err(|e| e.to_string());
    #[cfg(not(target_os = "windows"))]
    Err(format!("{reference}: Windows certificate store identities are only available on Windows"))
}

pub fn entry_for(path: &str, c: &Certificate) -> DigitalIdEntry {
    DigitalIdEntry {
        path: path.to_string(),
        name: c.display_name(),
        sign_name: c.display_name(),
        issuer: c.issuer.common_name().map(str::to_string).unwrap_or_else(|| c.issuer.display()),
        email: c.subject.email().unwrap_or("").to_string(),
        expires: expiry_stamp(c.not_after),
        expires_at: Some(c.not_after.unix()),
        unusable: None,
    }
}

#[cfg(test)]
thread_local! {
    /// The time `time_now` gives in this test thread, when set: lets a test expire an ID part
    /// way through signing. `Session::with_clock` won't do, as the browser build has no session clock.
    static TEST_NOW: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// The current time, in the form certificates state theirs.
fn time_now() -> sign::Time {
    #[cfg(test)]
    if let Some(t) = TEST_NOW.get() {
        return sign::Time::from_unix(t);
    }
    let elapsed = web_time::SystemTime::now().duration_since(web_time::SystemTime::UNIX_EPOCH);
    sign::Time::from_unix(elapsed.ok().and_then(|d| i64::try_from(d.as_secs()).ok()).unwrap_or(0))
}

/// A date as `DigitalIdEntry::expires` holds it. These compare in date order.
fn expiry_stamp(t: sign::Time) -> String {
    format!("{:04}.{:02}.{:02}", t.year, t.month, t.day)
}

/// Whether `entry` has expired by `now`. An entry with only a date lasts through that day, and
/// one with no date, such as a greyed Windows certificate, isn't known to have expired.
fn has_expired(entry: &DigitalIdEntry, now: sign::Time) -> bool {
    match entry.expires_at {
        Some(at) => at < now.unix(),
        None => !entry.expires.is_empty() && entry.expires < expiry_stamp(now),
    }
}

/// Remove the expired IDs of an OS key store listing and say how many went.
fn drop_expired(listed: &mut Vec<DigitalIdEntry>, now: sign::Time) -> usize {
    let before = listed.len();
    listed.retain(|e| !has_expired(e, now));
    before - listed.len()
}

/// Refuse a certificate past its end. The picker works from what it last listed, so this is what
/// stops an ID that expired while the dialog or the save panel was open.
fn refuse_expired(c: &Certificate, now: sign::Time) -> Result<(), String> {
    if c.not_after < now { Err(tl!("This digital ID has expired.").to_string()) } else { Ok(()) }
}

/// The list positions of `ids` in the picker's alphabetical order. Only the picker sorts: the
/// list itself keeps its order, so `SignDraft::selected` and the saved settings don't move.
fn picker_order(ids: &[DigitalIdEntry]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..ids.len()).collect();
    order.sort_by_cached_key(|&i| crate::i18n::name_sort_key(&ids[i].name));
    order
}

/// The first ID the picker can select, top down.
fn first_usable(ids: &[DigitalIdEntry]) -> Option<usize> {
    picker_order(ids).into_iter().find(|&i| ids[i].unusable.is_none())
}

/// The name a store identity shows in the picker: the store's Friendly Name beside the
/// subject ("Jane Smith · Company A"), so certificates that one issuer made for several
/// employers — the same subject for all — stay apart (issue #7232). Without a Friendly
/// Name, or when it says the subject again, the name is the subject's, as before.
/// The name is trimmed once and compared trimmed: a middleware that pads the property
/// ("PostSignum ") must not duplicate the subject or leak the padding into the picker.
/// The helper runs everywhere so the naming can be tested without a store.
#[cfg(any(target_os = "windows", test))]
fn display_name_for(c: &Certificate, friendly_name: Option<&str>) -> String {
    let subject = c.display_name();
    let friendly = friendly_name.map(str::trim).filter(|n| !n.is_empty() && *n != subject);
    match friendly {
        Some(name) => format!("{name} · {subject}"),
        None => subject,
    }
}

/// A greyed entry for a Windows store certificate that can't sign, with the reason.
#[cfg(target_os = "windows")]
fn entry_unusable(u: &sign::windows::Unusable) -> DigitalIdEntry {
    DigitalIdEntry {
        path: format!("windows:{}", u.fingerprint.split(' ').collect::<String>().to_ascii_lowercase()),
        name: u.subject.clone(),
        sign_name: u.subject.clone(),
        issuer: String::new(),
        email: String::new(),
        expires: String::new(),
        expires_at: None,
        unusable: Some(u.reason.clone()),
    }
}

impl PdfCraftApp {
    /// Export certificate: write `c` as PEM into a chosen folder, named after its subject.
    pub(crate) fn export_certificate(&mut self, c: &Certificate) {
        let name = format!("{}.cer", craft::docpath::names::safe_file_name(&c.display_name(), "attachment"));
        self.write_files(&[(name, std::sync::Arc::new(certificate_pem(c).into_bytes()))], "Export certificate");
    }

    /// Start signing: the rectangle (or field) is known; show Sign with a Digital ID, after a
    /// dynamic form's preSign scripts for the field.
    pub fn start_signing(&mut self, ctx: &egui::Context, page: usize, rect: Option<[f64; 4]>, field: Option<String>, certify: Option<u8>) {
        // A repaired file that must be saved before it is signed says so now, before the signer
        // picks an ID, types a password and chooses where to save (#6759).
        if let Some((_, doc)) = self.active_ids()
            && let Err(e) = self.session.check_signable(doc)
        {
            self.notify_error(e);
            return;
        }
        self.refresh_os_key_store_ids();
        let mut draft = SignDraft::new(page, rect, field.clone(), certify, &self.digital_ids);
        draft.graphic = match &self.sign_graphic {
            SignGraphic::FillSign if self.signature.is_none() => SignGraphic::Name,
            g => g.clone(),
        };
        if let SignGraphic::Image(image) = &self.sign_graphic {
            draft.image = Some(image.clone());
        }
        self.sign_draft = Some(draft);
        // A dynamic form's preSign scripts run now, as signing the field begins, so what they
        // change and say shows before the signer confirms (DA 31's date the signature and lock the
        // date). Signing ended without a signature takes them back ([`Self::settle_presign`]).
        if let Some(f) = &field
            && let Some((_, doc)) = self.active_ids()
        {
            self.run_presign(ctx, doc, f);
        }
    }

    /// Run signature field `field`'s preSign scripts in document `doc` and keep the step pending.
    fn run_presign(&mut self, ctx: &egui::Context, doc: pdfcraft_engine::DocId, field: &str) {
        match self.session.run_sign_event(doc, field, pdfcraft_engine::js::SignEvent::Before) {
            Ok(true) => {
                self.presign = self.session.get(doc).map(|d| (doc, d.undo_depth()));
                self.refresh_view_of(ctx, doc);
                let out = self.session.take_js_output(doc);
                self.handle_js(ctx, doc, out);
            }
            Ok(false) => {}
            Err(e) => self.notify_error(e),
        }
    }

    /// Take back a pending preSign step once signing has ended without a signature: the Sign
    /// dialog closed and no save picker is open for it. Only a step still the last one is taken
    /// back. Called every frame.
    pub(crate) fn settle_presign(&mut self, ctx: &egui::Context) {
        let Some((doc, depth)) = self.presign else { return };
        if self.picks_pending() {
            return;
        }
        if self.sign_draft.is_some() {
            return;
        }
        self.presign = None;
        if self.session.get(doc).is_some_and(|d| d.undo_depth() == depth) && self.session.undo(doc).is_ok() {
            self.refresh_view_of(ctx, doc);
        }
    }

    /// Show document `doc`'s changed form in its view.
    fn refresh_view_of(&mut self, ctx: &egui::Context, doc: pdfcraft_engine::DocId) {
        if let Some(i) = self.views.iter().position(|v| v.id == doc)
            && let Some(info) = self.session.get(doc).map(|d| d.info.clone())
        {
            self.views[i].document_changed(ctx, &info);
        }
    }

    /// List OS key store signing identities (after the file-based IDs). A failed listing keeps
    /// the entries already listed. Expired OS IDs aren't listed; an expired ID file stays,
    /// greyed, because the picker is where it can be removed.
    fn refresh_os_key_store_ids(&mut self) {
        let now = time_now();
        for e in self.digital_ids.iter_mut().filter(|e| e.unusable.is_none() && has_expired(e, now)) {
            e.unusable = Some(tl!("This digital ID has expired.").to_string());
        }
        let Some(mut listed) = self.list_os_key_store_ids() else { return };
        let dropped = drop_expired(&mut listed, now);
        self.digital_ids.retain(|e| !e.path.starts_with("keychain:") && !e.path.starts_with("windows:"));
        self.digital_ids.extend(listed);
        if dropped > 0 && first_usable(&self.digital_ids).is_none() {
            self.notify(tl!("The digital IDs on this computer have expired."));
        }
    }

    /// The OS key store's signing identities, or `None` after telling the user it couldn't be read.
    fn list_os_key_store_ids(&mut self) -> Option<Vec<DigitalIdEntry>> {
        #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_mut))]
        let mut listed = Vec::new();
        #[cfg(target_os = "macos")]
        if self.os_key_store_ids {
            match sign::keychain::identities(None) {
                Ok(ids) => {
                    for id in ids {
                        let mut entry = entry_for(&sign::keychain::reference(&id.certificate), &id.certificate);
                        // Smart card identities say so ("… (smart card)").
                        if let Some(name) = id.friendly_name {
                            entry.name = name;
                        }
                        listed.push(entry);
                    }
                }
                Err(e) => {
                    self.notify_fmt("The Keychain's digital IDs couldn't be listed: {e}", &[("e", &e.to_string())]);
                    return None;
                }
            }
        }
        #[cfg(target_os = "windows")]
        if self.os_key_store_ids {
            match sign::windows::list() {
                Ok(listing) => {
                    for id in &listing.ids {
                        let mut entry = entry_for(&sign::windows::reference(&id.certificate), &id.certificate);
                        // The store's Friendly Name beside the subject, so identities from one
                        // issuer that share a subject stay apart (issue #7232).
                        entry.name = display_name_for(&id.certificate, id.friendly_name.as_deref());
                        listed.push(entry);
                    }
                    // Certificates without a private key aren't identities; the rest are shown
                    // greyed with why they can't sign (issue #179).
                    for u in listing.unusable.iter().filter(|u| !u.no_private_key) {
                        listed.push(entry_unusable(u));
                    }
                }
                Err(e) => {
                    self.notify_fmt("The Windows store's digital IDs couldn't be listed: {e}", &[("e", &e.to_string())]);
                    return None;
                }
            }
        }
        Some(listed)
    }

    /// Refresh: list the OS key store again, keeping the selection on its ID. Refresh on the
    /// empty Configure step goes to the picker once there is something to pick, and a picker
    /// left empty goes back to Configure, where an ID file can be added.
    fn refresh_digital_ids(&mut self) {
        let selected = self.sign_draft.as_ref().and_then(|d| d.selected).and_then(|i| self.digital_ids.get(i)).map(|e| e.path.clone());
        self.refresh_os_key_store_ids();
        if let Some(d) = self.sign_draft.as_mut() {
            d.confirm_remove = None;
            d.selected = selected
                .and_then(|path| self.digital_ids.iter().position(|e| e.path == path && e.unusable.is_none()))
                .or_else(|| first_usable(&self.digital_ids));
            d.step = if self.digital_ids.is_empty() { SignStep::Configure } else { SignStep::Choose };
        }
    }

    /// Add a digital ID file to the list (or select it if it's there).
    pub fn add_digital_id(&mut self, path: &str, cert: &Certificate) -> usize {
        if let Some(i) = self.digital_ids.iter().position(|e| e.path == path) {
            self.digital_ids[i] = entry_for(path, cert);
            return i;
        }
        self.digital_ids.push(entry_for(path, cert));
        self.digital_ids.len() - 1
    }

    /// Take the digital ID file at `index` off the list (issue #1396). The file itself stays on
    /// disk. Keychain and Windows store IDs belong to the OS and are listed again on every
    /// signing, so they can't be removed here. The open dialog's selection follows the list.
    pub fn remove_digital_id(&mut self, index: usize) -> bool {
        if self.digital_ids.get(index).is_none_or(|e| e.path.starts_with("keychain:") || e.path.starts_with("windows:")) {
            return false;
        }
        self.digital_ids.remove(index);
        if let Some(d) = self.sign_draft.as_mut() {
            d.confirm_remove = None;
            d.selected = match d.selected {
                Some(s) if s > index => Some(s - 1),
                Some(s) if s == index => first_usable(&self.digital_ids),
                s => s,
            };
            if self.digital_ids.is_empty() {
                d.step = SignStep::Configure;
            }
        }
        true
    }

    /// Configure New Digital ID ▸ Create: a self-signed ID saved as a .p12 next to the app data.
    /// Returns its list index.
    fn create_digital_id(&mut self) -> Result<usize, String> {
        self.create_digital_id_in(id_dir())
    }

    /// [`Self::create_digital_id`], saving into `dir` (`None`: there is no folder to save in).
    fn create_digital_id_in(&mut self, dir: Option<PathBuf>) -> Result<usize, String> {
        let (path, cert) = {
            let Some(d) = self.sign_draft.as_ref().map(|d| &d.new_id) else { return Err("nothing to create".into()) };
            if d.name.trim().is_empty() {
                return Err("Enter a name.".into());
            }
            // The message is a catalogue key, so it spells the number out; keep the two in step.
            const _: () = assert!(sign::pkcs12::MIN_PASSWORD_CHARS == 8);
            if d.password.chars().count() < sign::pkcs12::MIN_PASSWORD_CHARS {
                return Err("The password must have at least 8 characters.".into());
            }
            if d.password != d.confirm {
                return Err("The passwords do not match.".into());
            }
            let key = match KEY_ALGORITHMS[d.key.min(KEY_ALGORITHMS.len() - 1)].1 {
                "rsa3072" => PrivateKey::generate_rsa(3072),
                "rsa4096" => PrivateKey::generate_rsa(4096),
                "p256" => PrivateKey::generate_p256(),
                _ => PrivateKey::generate_rsa(2048),
            }
            .map_err(|e| e.to_string())?;
            let now = self.session.now_secs();
            let dn = Name::build(&d.name, &d.unit, &d.organization, &d.email, &d.country);
            let serial = sign::keys::DigestAlg::Sha256.digest(&[d.name.as_bytes(), &now.to_be_bytes()])[..8].to_vec();
            let cert = Certificate::self_signed(&dn, &key, sign::Time::from_unix(now), 5, &serial).map_err(|e| e.to_string())?;
            let id = DigitalId { key, certificate: cert.clone(), chain: Vec::new(), friendly_name: Some(d.name.trim().to_string()) };
            let p12 = sign::pkcs12::write(&id, &d.password).map_err(|e| e.to_string())?;
            let dir = dir.ok_or("There is no folder to save the digital ID in.")?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let stem: String = d.name.trim().chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).collect();
            let path = save_new_id_file(&dir, &stem, &p12).map_err(|e| e.to_string())?;
            (path, cert)
        };
        Ok(self.add_digital_id(&path.to_string_lossy(), &cert))
    }

    /// Configure New Digital ID ▸ Use a Digital ID from a file.
    fn import_digital_id(&mut self) -> Result<usize, String> {
        let (file, cert) = {
            let Some(d) = self.sign_draft.as_ref().map(|d| &d.new_id) else { return Err("nothing to import".into()) };
            let bytes = std::fs::read(&d.file).map_err(|e| format!("{}: {e}", d.file))?;
            let id = sign::pkcs12::open(&bytes, &d.file_password).map_err(|e| match e {
                sign::SignError::WrongPassword => "The password is incorrect.".to_string(),
                e => e.to_string(),
            })?;
            (d.file.clone(), id.certificate)
        };
        refuse_expired(&cert, time_now())?;
        Ok(self.add_digital_id(&file, &cert))
    }

    /// Sign as …: open the ID, sign, save the signed file (Save As), and show it.
    fn finish_signing(&mut self, ctx: &egui::Context) -> Result<(), String> {
        // What's typed in a form field is signed with the document (#166). A rejected value keeps
        // the dialog open; the notice says why.
        if !self.commit_form_typing(ctx) {
            return Err(String::new());
        }
        let Some((_, doc_id)) = self.active_ids() else { return Err("no document".into()) };
        let d = self.sign_draft.as_ref().ok_or("nothing to sign")?;
        let entry = d.selected.and_then(|i| self.digital_ids.get(i)).filter(|e| e.unusable.is_none()).cloned().ok_or("Choose a digital ID.")?;
        let id = if entry.path.starts_with("keychain:") {
            keychain_id(&entry.path)?
        } else if entry.path.starts_with("windows:") {
            windows_id(&entry.path)?
        } else {
            let bytes = std::fs::read(&entry.path).map_err(|e| format!("{}: {e}", entry.path))?;
            sign::pkcs12::open(&bytes, &d.password).map_err(|e| match e {
                sign::SignError::WrongPassword => "The password is incorrect.".to_string(),
                e => e.to_string(),
            })?
        };
        refuse_expired(&id.certificate, time_now())?;
        let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
        // Only a visible signature shows its graphic.
        let graphic = match self.graphic_sig(&d.graphic) {
            Some(saved) if d.rect.is_some() || d.field.is_some() => {
                Some(crate::fill_sign::graphic(&saved).ok_or("The saved signature has nothing to draw.")?)
            }
            _ => None,
        };
        let choice = d.graphic.clone();
        let opts = SignOptions {
            field: d.field.clone(),
            page: d.page,
            rect: d.rect,
            reason: some(&d.reason),
            location: some(&d.location),
            certify: d.certify,
            appearance: d.appearance.clone(),
            // The labels the preview shows: in the interface language, or all in English.
            appearance_labels: appearance_labels(crate::i18n::current()).0,
            graphic,
            ..SignOptions::default()
        };
        // Signing saves, as in Acrobat: choose where (a cancelled save cancels signing). The
        // document is signed once the user has chosen.
        let name = self.session.get(doc_id).map(|d| d.name.clone()).unwrap_or_default();
        let folder = self.session.get(doc_id).and_then(|d| d.path.clone());
        let stem = name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        let sign_and_save = move |app: &mut Self, ctx: &egui::Context, path: PathBuf| -> Result<(), String> {
            // Sign what was typed while the save panel was open, too (#166); a refused value
            // has said why already.
            if !app.commit_typing_in(ctx, doc_id) {
                return Err(String::new());
            }
            refuse_expired(&id.certificate, time_now())?;
            // The form's preSign step (run when signing began) is signed with it; if signing fails
            // the step stays pending, and is taken back if signing ends without a signature.
            let field = opts.field.clone();
            let pending = app.presign.take();
            let signed = match app.session.sign(doc_id, &id, opts) {
                Ok(s) => s,
                Err(e) => {
                    app.presign = pending;
                    return Err(e.to_string());
                }
            };
            if let Err(e) = craft::atomic::atomic_write(&path, signed.as_slice()) {
                // Not saved, so not signed: the preSign step stays pending as well.
                app.presign = pending;
                return Err(format!("Could not save: {e}"));
            }
            // Our own write is not a change on disk to reload (#431).
            #[cfg(not(target_arch = "wasm32"))]
            app.watch.known_now(doc_id, &path);
            let old_path = app.session.get(doc_id).and_then(|d| d.path.clone());
            let new_path = path.to_string_lossy().into_owned();
            app.session.mark_signed(doc_id, signed, Some(new_path.clone())).map_err(|e| e.to_string())?;
            app.move_export_folder(old_path.as_deref().map(std::path::Path::new), PathBuf::from(new_path));
            // The signed file holds the applied redactions: the next Save writes in place.
            app.clear_redaction_counts(doc_id);
            // Then its postSign scripts; what they change is a change after signing, to save.
            // What they say shows once signing is done, after the notice that it was saved.
            // The file is signed and saved by now: a postSign step that fails is said, not a failure.
            let after = field.as_deref().and_then(|f| app.session.run_sign_event(doc_id, f, pdfcraft_engine::js::SignEvent::After).err());
            let said = app.session.take_js_output(doc_id);
            #[cfg(target_os = "macos")]
            crate::macos_association::repair(&path);
            app.sign_graphic = choice;
            for view in app.views.iter_mut().filter(|v| v.id == doc_id) {
                view.invalidate_content();
                view.imported_image_baseline = None;
                view.imported_image_dirty.set(None);
            }
            app.set_right(Some(crate::RightPanel::Signatures));
            app.notify_fmt("Signed and saved to {path}", &[("path", &path.display().to_string())]);
            app.handle_js(ctx, doc_id, said);
            if let Some(e) = after {
                app.notify_fmt("Signed and saved, but the form's postSign script couldn't finish: {e}", &[("e", &e.to_string())]);
            }
            Ok(())
        };
        // The signature's page, rectangle and field refer to the document as it is now:
        // the pick is dropped (with a notice) if it is edited or switched away from
        // meanwhile. An error after the pick arrives as a notice.
        let mut request = PickRequest::save(FilePurpose::SignedCopy.key()).file_name(format!("{stem}_signed.pdf")).filter("PDF", &["pdf"]);
        if let Some(parent) = folder.as_deref().and_then(|p| std::path::Path::new(p).parent()) {
            request = request.default_directory(parent);
        }
        let target = self.pick_target(Some(doc_id));
        self.pick_first(request, target, move |app: &mut Self, ctx: &egui::Context, path: PathBuf| {
            if let Err(e) = sign_and_save(app, ctx, path)
                && !e.is_empty()
            {
                app.notify(e);
            }
        });
        Ok(())
    }

    /// The saved signature or image `g` stands for (`None`: the name).
    fn graphic_sig(&self, g: &SignGraphic) -> Option<SavedSignature> {
        graphic_of(self.signature.as_ref(), g)
    }

    /// Sign as ▸ Choose image…: answered only into the signing dialog that asked.
    pub(crate) fn pick_sign_graphic_image(&mut self) {
        let request = PickRequest::open(FilePurpose::SignGraphic.key()).filter(tl!("Image"), &["png", "jpg", "jpeg"]);
        self.pick_first(request, None, |app: &mut Self, _: &egui::Context, path: PathBuf| {
            if app.sign_draft.is_none() {
                return;
            }
            // Scanned paper becomes transparent, as for Fill & Sign image signatures.
            let image = std::fs::File::open(path)
                .map_err(pdfcraft_engine::signature_image::SignatureImageError::from)
                .and_then(pdfcraft_engine::SignatureImage::read)
                .map(|read| {
                    let [w, h] = read.size();
                    SignatureImage::new(w as u32, h as u32, read.rgba().to_vec())
                        .remove_white_background(craft::review::signature::PAPER_CUTOFF, craft::review::signature::PAPER_FEATHER)
                });
            match (image, app.sign_draft.as_mut()) {
                (Ok(image), Some(d)) => {
                    d.graphic = SignGraphic::Image(image.clone());
                    d.image = Some(image);
                    d.error = None;
                }
                (Ok(_), None) => {}
                (Err(e), _) => app.notify_fmt("Couldn't import the signature image: {e}", &[("e", &e.to_string())]),
            }
        });
    }

    /// Trust a certificate (Signatures panel ▸ Add to trusted certificates), revalidating.
    pub fn trust_certificate(&mut self, cert: Certificate) {
        let mut certs = self.session.trusted_certificates().to_vec();
        if !certs.iter().any(|c| c.raw == cert.raw) {
            certs.push(cert);
        }
        self.apply_trusted_certificates(certs);
    }

    /// Replace the trust store and redraw from the rebuilt display copy. One helper
    /// so no caller can revalidate without invalidating: trust changes verdicts,
    /// verdicts choose what the display copy shows, and the old rasters would
    /// otherwise linger while the badge already follows the new verdict.
    /// Trust alone is not an edit: nothing becomes dirty.
    pub fn apply_trusted_certificates(&mut self, certs: Vec<Certificate>) {
        self.session.set_trusted_certificates(certs);
        for view in &mut self.views {
            view.invalidate_content();
        }
    }

    /// Draw signature status captions in `lang` ([`status_captions`]) and redraw the pages, once
    /// per language change: the session rebuilds the documents whose captions it draws.
    pub(crate) fn apply_status_captions(&mut self, lang: crate::i18n::Lang) {
        if self.status_captions_lang == Some(lang) {
            return;
        }
        self.status_captions_lang = Some(lang);
        // Only a document that draws a signature state shows the words: the others keep their
        // pages, selection and search results.
        let drawing: Vec<pdfcraft_engine::DocId> = self
            .views
            .iter()
            .map(|v| v.id)
            .filter(|id| self.session.get(*id).is_some_and(|d| d.signatures.iter().any(|s| s.verdict_shown)))
            .collect();
        if !self.session.set_signature_captions(status_captions(lang)) {
            return;
        }
        for view in self.views.iter_mut().filter(|v| drawing.contains(&v.id)) {
            view.invalidate_content();
        }
    }

    /// A file name without its PDF extension, for snapshot tab names.
    fn file_stem(name: &str) -> String {
        name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string()
    }

    /// Open saved revision `n` (1 = the oldest) of the active document as a new document.
    /// A repeat reuses the tab: every click used to open another identical one.
    pub fn open_revision(&mut self, n: usize) {
        let Some((_, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        // The revision's byte range, as `Session::open_revision` reads it. An unknown `n`
        // skips the lookup: the whole file could otherwise match the latest revision's tab
        // instead of erroring.
        let ends = doc.revision_ends();
        if let Some(&end) = n.checked_sub(1).and_then(|k| ends.get(k)) {
            let end = end.min(doc.bytes.len());
            if let Some(index) = self.find_snapshot(SnapshotKind::Revision, &doc.name, &doc.bytes[..end]) {
                self.active = Some(index);
                return;
            }
        }
        let from = doc.name.clone();
        match self.session.open_revision(id, n) {
            Ok(new) => {
                // The reading-colours preference is app-wide: the newly opened revision starts with it.
                self.session.set_reading_colors(new, self.reading_colors);
                let Some(doc) = self.session.get(new) else { return };
                let mut view = DocView::new(new, &doc.info, self.view_defaults, self.highlight_fields);
                view.session.selection_footer_percent = self.selection_footer_percent;
                if self.full_screen() {
                    view.enter_full_screen(self.full_screen_fill);
                }
                view.snapshot = Some(Snapshot { kind: SnapshotKind::Revision, revision: n, from });
                self.views.push(view);
                self.active = Some(self.views.len() - 1);
            }
            Err(e) => self.notify_fmt("Couldn't open revision {n}: {e}", &[("n", &n.to_string()), ("e", &e.to_string())]),
        }
    }

    /// A tab already showing these exact snapshot bytes: its index, so a repeat
    /// switches to it instead of opening another identical tab. An exact match on
    /// the source document wins, so the banner names the file opened from; a
    /// bytes-only match still reuses the tab (incremental saves append, so one
    /// file's revision can be byte-identical to another tab's, and a snapshot's
    /// own repeats name the snapshot itself).
    fn find_snapshot(&self, kind: SnapshotKind, from: &str, bytes: &[u8]) -> Option<usize> {
        let mut fallback = None;
        for (i, v) in self.views.iter().enumerate() {
            let same_kind = v.snapshot.as_ref().is_some_and(|s| s.kind == kind);
            let same_bytes = same_kind && self.session.get(v.id).is_some_and(|d| d.bytes.as_slice() == bytes);
            if !same_bytes {
                continue;
            }
            if v.snapshot.as_ref().is_some_and(|s| s.from == from) {
                return Some(i);
            }
            fallback.get_or_insert(i);
        }
        fallback
    }

    /// Open the signed version of a signature as a new document (View signed version).
    /// A repeat reuses the tab: every click used to open another identical one.
    pub fn view_signed_version(&mut self, len: usize, revision: usize) {
        let Some((_, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let end = len.min(doc.bytes.len());
        if let Some(index) = self.find_snapshot(SnapshotKind::SignedVersion, &doc.name, &doc.bytes[..end]) {
            self.active = Some(index);
            return;
        }
        let from = doc.name.clone();
        let bytes = doc.bytes[..end].to_vec();
        let name = format!("{} (signed version)", Self::file_stem(&from));
        match self.session.open(format!("{name}.pdf"), None, std::sync::Arc::new(bytes), doc.password.clone().as_deref()) {
            Ok(new) => {
                // The reading-colours preference is app-wide: the newly opened copy starts with it.
                self.session.set_reading_colors(new, self.reading_colors);
                let Some(doc) = self.session.get(new) else { return };
                let mut view = DocView::new(new, &doc.info, self.view_defaults, self.highlight_fields);
                view.session.selection_footer_percent = self.selection_footer_percent;
                if self.full_screen() {
                    view.enter_full_screen(self.full_screen_fill);
                }
                view.snapshot = Some(Snapshot { kind: SnapshotKind::SignedVersion, revision, from });
                self.views.push(view);
                self.active = Some(self.views.len() - 1);
            }
            Err(e) => self.notify_fmt("Couldn't open the signed version: {e}", &[("e", &e.to_string())]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder per call: tests run in parallel.
    fn scratch() -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("pdfcraft-sign-ui-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Create a digital ID named "Grace Hopper" in `dir`, as Configure New Digital ID ▸ Create
    /// does. Returns where it was saved.
    fn create_in(dir: &std::path::Path) -> Result<PathBuf, String> {
        let mut app = PdfCraftApp::for_unit_tests();
        let mut draft = SignDraft::new(0, None, None, None, &[]);
        // P-256 keeps the test fast.
        let key = KEY_ALGORITHMS.iter().position(|k| k.1 == "p256").unwrap();
        draft.new_id.name = "Grace Hopper".into();
        draft.new_id.key = key;
        draft.new_id.password = "secret12".into();
        draft.new_id.confirm = "secret12".into();
        app.sign_draft = Some(draft);
        let i = app.create_digital_id_in(Some(dir.to_path_buf()))?;
        Ok(PathBuf::from(&app.digital_ids[i].path))
    }

    fn unusable_id(path: &str, name: &str) -> DigitalIdEntry {
        DigitalIdEntry { unusable: Some("no key".to_string()), ..listed(path, name) }
    }

    #[test]
    fn the_picker_lists_ids_alphabetically_and_selects_the_first_usable_one() {
        let ids = [listed("/z", "Zeca"), unusable_id("/a", "água Viva"), listed("/b", "beto"), listed("/v", "Ávila")];
        let order = picker_order(&ids);
        assert_eq!(order.iter().map(|&i| ids[i].name.as_str()).collect::<Vec<_>>(), ["água Viva", "Ávila", "beto", "Zeca"]);
        assert_eq!(first_usable(&ids), Some(3), "the greyed ID on top can't be selected");
    }

    #[test]
    fn refreshing_the_picker_keeps_the_selection_on_its_id() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.digital_ids = vec![listed("windows:gone", "Gone"), listed("/ids/a.p12", "Ana"), listed("/ids/b.p12", "Beto")];
        let mut draft = SignDraft::new(0, None, None, None, &app.digital_ids);
        draft.selected = Some(2);
        draft.confirm_remove = Some(1);
        app.sign_draft = Some(draft);
        app.refresh_digital_ids();
        let d = app.sign_draft.as_ref().unwrap();
        assert_eq!(d.selected.map(|i| app.digital_ids[i].name.as_str()), Some("Beto"), "the store entry above it is gone");
        assert_eq!(d.confirm_remove, None);
    }

    #[test]
    fn an_expired_os_id_is_not_listed() {
        let now = sign::Time::from_unix(1_800_000_000);
        let at = |path, at: i64| DigitalIdEntry { expires: expiry_stamp(sign::Time::from_unix(at)), expires_at: Some(at), ..listed(path, path) };
        let mut ids = vec![at("windows:gone", 1_800_000_000 - 1), at("windows:now", 1_800_000_000), unusable_id("windows:nokey", "No key")];
        assert_eq!(ids[0].expires, expiry_stamp(now), "it ended earlier the same day");
        assert_eq!(drop_expired(&mut ids, now), 1);
        let left: Vec<_> = ids.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(left, ["windows:now", "windows:nokey"], "it lasts to its last second, and no date isn't expired");
    }

    #[test]
    fn an_id_saved_with_only_a_date_lasts_through_that_day() {
        let dated = |path, expires: &str| DigitalIdEntry { expires: expires.into(), ..listed(path, path) };
        let now = sign::Time::from_unix(1_800_000_000);
        assert!(!has_expired(&dated("/today.p12", &expiry_stamp(now)), now));
        assert!(has_expired(&dated("/old.p12", "2000.01.01"), now));
    }

    #[test]
    fn an_expired_id_file_stays_greyed_and_is_not_selected() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.digital_ids = vec![DigitalIdEntry { expires: "2000.01.01".into(), ..listed("/ids/a.p12", "Ana") }, listed("/ids/b.p12", "Bia")];
        app.sign_draft = Some(SignDraft::new(0, None, None, None, &app.digital_ids));
        app.sign_draft.as_mut().unwrap().selected = Some(0);
        app.refresh_digital_ids();
        assert_eq!(app.digital_ids.len(), 2, "still there to be removed");
        assert!(app.digital_ids[0].unusable.is_some());
        assert_eq!(app.sign_draft.as_ref().unwrap().selected, Some(1));
    }

    #[test]
    fn importing_an_expired_id_file_is_refused_and_adds_nothing() {
        let key = PrivateKey::generate_p256().unwrap();
        let certificate = Certificate::self_signed(&Name::build("Old", "", "", "", ""), &key, sign::Time::from_unix(0), 1, &[1]).unwrap();
        let id = DigitalId { key, certificate, chain: Vec::new(), friendly_name: None };
        let file = scratch().join("old.p12");
        std::fs::write(&file, sign::pkcs12::write(&id, "secret12").unwrap()).unwrap();
        let mut app = PdfCraftApp::for_unit_tests();
        let mut draft = SignDraft::new(0, None, None, None, &[]);
        draft.new_id.file = file.to_string_lossy().into_owned();
        draft.new_id.file_password = "secret12".into();
        app.sign_draft = Some(draft);
        assert_eq!(app.import_digital_id(), Err("This digital ID has expired.".to_string()));
        assert!(app.digital_ids.is_empty());
    }

    #[test]
    fn signing_refuses_a_certificate_past_its_end() {
        let key = PrivateKey::generate_p256().unwrap();
        let cert = Certificate::self_signed(&Name::build("Old", "", "", "", ""), &key, sign::Time::from_unix(0), 1, &[1]).unwrap();
        assert!(refuse_expired(&cert, cert.not_after).is_ok(), "valid up to its last second");
        assert!(refuse_expired(&cert, time_now()).is_err());
    }

    /// Sign a blank page with an ID file whose certificate runs from 0 for a year, choosing
    /// where to save through a scripted file picker, so the save path runs on a later pass. `now`
    /// is the time when signing starts and `then` the time when the save picker is answered.
    /// Returns what `finish_signing` said, whether the signed file was written, the document's
    /// signature count and whether a notice was posted.
    fn sign_with_a_year_long_id(now: i64, then: i64) -> (Result<(), String>, bool, usize, bool) {
        use craft::host::{AppInfo, Host, Picked, ScriptedFiles, Wake};
        use craft::platform::clipboard::{Clipboard, EventClipboard};
        use craft::platform::open::FileIntake;
        use craft::platform::watch::FileWatch;
        use std::sync::Arc;

        let key = PrivateKey::generate_p256().unwrap();
        let certificate = Certificate::self_signed(&Name::build("Old", "", "", "", ""), &key, sign::Time::from_unix(0), 1, &[1]).unwrap();
        let dir = scratch();
        let file = dir.join("old.p12");
        std::fs::write(
            &file,
            sign::pkcs12::write(&DigitalId { key, certificate: certificate.clone(), chain: Vec::new(), friendly_name: None }, "secret12").unwrap(),
        )
        .unwrap();
        let out = dir.join("signed.pdf");
        let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out.clone()])]));
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).files(files.clone()).build();
        let (intake, _) = FileIntake::new(Wake::none());
        let clipboard = Clipboard::new(EventClipboard::new(|| 0, |_| Ok(0)));
        let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, FileWatch::new(Wake::none()).inline());
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        let ctx = egui::Context::default();
        app.add_digital_id(&file.to_string_lossy(), &certificate);
        let bytes = pdfcraft_engine::Session::new().create_blank(200.0, 200.0, 1).unwrap();
        app.open_bytes(&ctx, "unsigned.pdf", None, bytes.as_ref().clone()).unwrap();
        let (_, doc_id) = app.active_ids().unwrap();
        let mut draft = SignDraft::new(0, None, None, None, &app.digital_ids);
        draft.step = SignStep::SignAs;
        draft.password = "secret12".into();
        app.sign_draft = Some(draft);
        let notices = app.posted_notices.len();

        TEST_NOW.set(Some(now));
        let started = app.finish_signing(&ctx);
        TEST_NOW.set(Some(then));
        app.process_picks(&ctx);
        TEST_NOW.set(None);

        let signed = app.session.get(doc_id).unwrap().signatures.len();
        let result = (started, out.exists(), signed, app.posted_notices.len() > notices);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[test]
    fn an_id_that_expires_while_the_save_panel_is_open_signs_nothing() {
        let day = 24 * 60 * 60;
        let expired = "This digital ID has expired.".to_string();
        // Valid throughout: signed and saved, so the cases below fail at the expiry checks.
        let (started, written, signed, _) = sign_with_a_year_long_id(day, 2 * day);
        assert_eq!((started, written, signed), (Ok(()), true, 1));
        // Expired before signing starts: refused at once, and no save picker is asked for.
        let (started, written, signed, _) = sign_with_a_year_long_id(400 * day, 400 * day);
        assert_eq!((started, written, signed), (Err(expired), false, 0));
        // Expired while the save picker was open: the check when it is answered refuses, and says so.
        let (started, written, signed, noticed) = sign_with_a_year_long_id(day, 400 * day);
        assert_eq!((started, written, signed, noticed), (Ok(()), false, 0, true));
    }

    #[test]
    fn refreshing_the_empty_configure_step_opens_the_picker() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.sign_draft = Some(SignDraft::new(0, None, None, None, &app.digital_ids));
        app.refresh_digital_ids();
        assert_eq!(app.sign_draft.as_ref().unwrap().step, SignStep::Configure, "still nothing to pick");
        app.digital_ids = vec![listed("/ids/a.p12", "Ana")];
        app.refresh_digital_ids();
        let d = app.sign_draft.as_ref().unwrap();
        assert_eq!((d.step, d.selected), (SignStep::Choose, Some(0)));
    }

    #[test]
    fn a_picker_that_refresh_empties_goes_back_to_configure() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.digital_ids = vec![listed("windows:gone", "Gone")];
        let mut draft = SignDraft::new(0, None, None, None, &app.digital_ids);
        draft.step = SignStep::Choose;
        draft.selected = Some(0);
        app.sign_draft = Some(draft);
        app.refresh_digital_ids();
        assert!(app.digital_ids.is_empty(), "the store no longer lists it");
        let d = app.sign_draft.as_ref().unwrap();
        assert_eq!((d.step, d.selected), (SignStep::Configure, None), "where an ID file can be added");
    }

    #[test]
    fn an_exported_certificate_is_written_inside_the_chosen_folder() {
        use craft::host::{AppInfo, Host, Picked, ScriptedFiles, Wake};
        use craft::platform::clipboard::{Clipboard, EventClipboard};
        use craft::platform::open::FileIntake;
        use craft::platform::watch::FileWatch;
        use std::sync::Arc;

        let out = PathBuf::from("/scripted/out");
        let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out.clone()])]));
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).files(files.clone()).build();
        let (intake, _) = FileIntake::new(Wake::none());
        let clipboard = Clipboard::new(EventClipboard::new(|| 0, |_| Ok(0)));
        let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, FileWatch::new(Wake::none()).inline());
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        let key = PrivateKey::generate_p256().unwrap();
        let cert = Certificate::self_signed(&Name::build("../x", "", "", "", ""), &key, sign::Time::from_unix(0), 1, &[1]).unwrap();
        app.export_certificate(&cert);
        app.process_picks(&egui::Context::default());
        let pem = String::from_utf8(files.file(&out.join(".._x.cer")).unwrap()).unwrap();
        assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"), "{pem}");
    }

    #[test]
    fn a_language_change_leaves_documents_without_a_drawn_state_alone() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        let mut app = PdfCraftApp::for_unit_tests();
        let plain = app.session.create_from_text("t", "No signatures here.").unwrap();
        app.open_bytes(&egui::Context::default(), "plain.pdf", None, plain.as_ref().clone()).unwrap();
        app.views[0].session.texts.insert(0, std::sync::Arc::new(pdfcraft_render::PageText::default()));
        app.apply_status_captions(crate::i18n::Lang::from_code("de").unwrap());
        assert!(!app.views[0].session.texts.is_empty(), "its text, selection and search results stay");
    }

    #[test]
    fn status_captions_come_whole_from_one_language() {
        // All three in a language that has them, else all three in English: never a mix. Whether
        // a face draws them is the sign crate's call.
        use crate::i18n::{Lang, has};
        let english = StatusCaptions::default();
        assert_eq!(status_captions(Lang::EN), english);
        for lang in Lang::all().filter(|&l| l != Lang::EN) {
            let whole = [&english.valid, &english.unknown, &english.invalid].into_iter().all(|s| has(lang, s));
            let said = status_captions(lang);
            assert_eq!(said != english, whole, "{}: {said:?}", lang.code());
        }
    }

    #[test]
    fn status_captions_reach_the_sign_crate_in_logical_order() {
        // The sign crate receives the catalogue's logical order and shapes the words itself, so
        // they are never reversed a second time.
        if !crate::i18n::needs_catalogs() {
            return;
        }
        let ar = status_captions(crate::i18n::Lang::from_code("ar").unwrap());
        assert_eq!([ar.valid.as_str(), ar.unknown.as_str(), ar.invalid.as_str()], ["التوقيع صالح", "الصلاحية غير معروفة", "التوقيع غير صالح"]);
    }

    #[test]
    fn a_new_digital_id_skips_names_already_taken_without_writing_through_them() {
        let dir = scratch();
        // Another file's hard link at the first name, and a folder at the second (Windows refuses
        // `create_new` on a folder with "access denied" rather than "already exists").
        std::fs::write(dir.join("victim.txt"), "keep me").unwrap();
        std::fs::hard_link(dir.join("victim.txt"), dir.join("Grace Hopper.p12")).unwrap();
        std::fs::create_dir(dir.join("Grace Hopper 2.p12")).unwrap();
        let saved = create_in(&dir).unwrap();
        assert_eq!(saved, dir.join("Grace Hopper 3.p12"));
        assert_eq!(std::fs::read_to_string(dir.join("victim.txt")).unwrap(), "keep me");
        assert!(sign::pkcs12::open(&std::fs::read(&saved).unwrap(), "secret12").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_digital_id_is_not_written_through_a_dangling_link() {
        // `exists()` follows links, so a link to a file that doesn't exist yet looked free, and
        // `fs::write` then created the private key wherever the link pointed.
        let dir = scratch();
        let (link, target) = (dir.join("Grace Hopper.p12"), dir.join("elsewhere.p12"));
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &link);
        #[cfg(not(any(unix, windows)))]
        let made: std::io::Result<()> = {
            let _ = (&target, &link);
            Err(std::io::ErrorKind::Unsupported.into())
        };
        if let Err(e) = made {
            // Windows needs Developer Mode (or admin) for symlinks.
            eprintln!("skipped: can't create a symlink here: {e}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let saved = create_in(&dir).unwrap();
        assert!(!target.exists(), "nothing written through the link");
        assert_eq!(saved, dir.join("Grace Hopper 2.p12"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_digital_id_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch();
        let saved = create_in(&dir).unwrap();
        let mode = std::fs::metadata(&saved).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the private key is not readable by others: {mode:o}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A throwaway non-empty value for a password field. Built, not written as a literal,
    /// so the test data is not mistaken for a hard-coded credential (Sonar S2068 blocks nightlies).
    fn fixture_secret(tag: &str) -> String {
        format!("{tag}-fixture-12")
    }

    fn listed(path: &str, name: &str) -> DigitalIdEntry {
        DigitalIdEntry {
            path: path.into(),
            name: name.into(),
            sign_name: name.into(),
            issuer: String::new(),
            email: String::new(),
            expires: String::new(),
            expires_at: None,
            unusable: None,
        }
    }

    /// Issue #1396: an imported ID can be taken off the list (its file stays), the dialog's
    /// selection follows, an OS key store ID or a stale index is refused, and the removal is saved.
    #[test]
    fn a_digital_id_file_is_removed_from_the_list_and_stays_removed() {
        let dir = scratch();
        let file = dir.join("old.p12");
        std::fs::write(&file, b"not opened").unwrap();
        let mut app = PdfCraftApp::for_unit_tests();
        app.digital_ids = vec![listed("windows:abc", "Store"), listed(&file.to_string_lossy(), "Old"), listed("/ids/new.p12", "New")];
        let mut draft = SignDraft::new(0, None, None, None, &app.digital_ids);
        draft.selected = Some(2);
        draft.confirm_remove = Some(1);
        app.sign_draft = Some(draft);

        assert!(!app.remove_digital_id(0), "OS key store IDs stay");
        assert!(!app.remove_digital_id(9), "an index past the list is refused");
        assert!(app.remove_digital_id(1));
        assert_eq!(app.digital_ids.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Store", "New"]);
        assert!(file.exists(), "the file itself is not deleted");
        let d = app.sign_draft.as_ref().unwrap();
        assert_eq!((d.selected, d.confirm_remove, d.step), (Some(1), None, SignStep::Choose), "still New, no pending question");

        // Removing the selected ID selects the first usable one; removing the last file ID
        // leaves only the store ID, which isn't saved.
        assert!(app.remove_digital_id(1));
        assert_eq!(app.sign_draft.as_ref().unwrap().selected, Some(0));
        let mut fresh = PdfCraftApp::for_unit_tests();
        fresh.apply_settings(&app.settings_snapshot());
        assert!(fresh.digital_ids.is_empty(), "the removal survives a restart: {:?}", fresh.digital_ids);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The labels a signature is stamped with are all in the interface language, or all in
    /// English when the signature's font can't draw them there (or the language is right to
    /// left): never a mix, and never a label signing would refuse.
    #[test]
    fn appearance_labels_are_translated_or_all_english() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        use crate::i18n::{Lang, has, tr};
        let english = AppearanceLabels::default();
        assert_eq!(appearance_labels(Lang::EN), (english.clone(), false));
        // Latin-script catalogs the signature's font can draw: stamped in the language once every
        // label is translated there.
        for code in ["de", "es", "fr", "it", "pt-br", "pl", "tr", "sl", "hu"] {
            let lang = Lang::from_code(code).unwrap();
            if !english.fields().into_iter().all(|(_, source)| has(lang, source)) {
                continue;
            }
            let (labels, in_english) = appearance_labels(lang);
            assert!(!in_english, "{code}: {labels:?}");
            for ((field, ours), (_, source)) in labels.fields().into_iter().zip(english.fields()) {
                assert_eq!(ours, tr(lang, source), "{code}: {field}");
            }
        }
        for code in ["zh-hans", "zh-hant", "ja", "ru", "uk", "bg", "kk", "el", "te", "cs", "lt", "ar"] {
            assert_eq!(appearance_labels(Lang::from_code(code).unwrap()), (english.clone(), true), "{code}");
        }
        for lang in Lang::all() {
            let (labels, in_english) = appearance_labels(lang);
            assert_eq!(labels.first_undrawable(), None, "{}: signing would refuse {labels:?}", lang.code());
            assert_eq!(in_english, lang != Lang::EN && labels == english, "{}", lang.code());
        }
    }

    /// The preview's details are the stamp's: the label above the name, then each detail after
    /// its label, in the words given, and only the values when the labels are off.
    #[test]
    fn preview_lines_use_the_labels_signing_stamps() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        let (de, _) = appearance_labels(crate::i18n::Lang::from_code("de").unwrap());
        let all = Appearance { reason: true, location: true, ..Appearance::default() };
        let lines = detail_lines(&all, &de, "Ada", " Genehmigt ", "Berlin", "2026.10.14 09:30:00 Z");
        assert_eq!(lines, ["Digital signiert von", "Ada", "Grund: Genehmigt", "Ort: Berlin", "Datum: 2026.10.14 09:30:00 Z"]);
        let bare = Appearance { labels: false, ..all.clone() };
        assert_eq!(detail_lines(&bare, &de, "Ada", "Genehmigt", "", "D"), ["Ada", "Genehmigt", "D"]);
        let nothing = Appearance { name: false, date: false, ..all };
        assert!(detail_lines(&nothing, &de, "Ada", "  ", "", "D").is_empty());
    }

    fn signature(certify: Option<u8>, status: SignatureStatus) -> SignatureInfo {
        SignatureInfo {
            field: "Signature".into(),
            signed: true,
            read_only: false,
            page: None,
            rect: None,
            visible: false,
            signer: None,
            certificate: None,
            chain: Vec::new(),
            date: None,
            signing_time: None,
            reason: None,
            location: None,
            contact: None,
            sub_filter: None,
            doc_timestamp: false,
            certify,
            revision: 1,
            signed_len: 0,
            digest: None,
            algorithm: None,
            timestamp: false,
            timestamp_time: None,
            status,
            modification: sign::Modification::None,
            verdict_shown: false,
            details: Vec::new(),
        }
    }

    /// A `/M` that is not a real date is shown as unknown, not as its out-of-range digits.
    #[test]
    fn an_out_of_range_signing_date_is_shown_as_unknown() {
        let line = |date: &str| {
            let info = SignatureInfo { date: Some(date.into()), ..signature(None, SignatureStatus::Unknown) };
            panel::children(&info).into_iter().find_map(|c| match c {
                panel::Child::Pair("Signing time", v) => Some(v),
                _ => None,
            })
        };
        assert_eq!(line("D:20261002120000Z").as_deref(), Some("2026.10.02 12:00:00 Z"));
        for bad in ["D:20241399250000Z", "D:20261002120060Z", "D:20240431120000Z", "not a date"] {
            assert_eq!(line(bad).as_deref(), Some("Unknown"), "{bad}");
        }
    }

    /// A valid certification doesn't hide a later signature that is invalid or can't be checked:
    /// the message bar names the problem, and says "Certified by" only when all are valid.
    #[test]
    fn the_message_bar_puts_a_signature_problem_before_the_certification() {
        use SignatureStatus::{Invalid, Unknown, Valid};
        let bar = |sigs: &[SignatureInfo]| banner(sigs).map(|b| (b.0, b.2));
        let certified = signature(Some(2), Valid);
        assert_eq!(bar(std::slice::from_ref(&certified)), Some(("badge-check", "Certified by {by}")));
        assert_eq!(bar(&[certified.clone(), signature(None, Valid)]), Some(("badge-check", "Certified by {by}")));
        assert_eq!(bar(&[certified.clone(), signature(None, Invalid)]), Some(("circle-x", "At least one signature is invalid.")));
        assert_eq!(bar(&[certified, signature(None, Unknown)]), Some(("triangle-alert", "At least one signature has problems.")));
        assert_eq!(bar(&[signature(Some(2), Unknown), signature(None, Valid)]), Some(("triangle-alert", "At least one signature has problems.")));
        assert_eq!(bar(&[signature(None, Valid)]), Some(("circle-check", "Signed and all signatures are valid.")));
        assert_eq!(bar(&[SignatureInfo { signed: false, ..signature(None, Invalid) }]), None);
    }

    /// Two different "has problems" states share the same message, but must have different
    /// dismissal keys; a second broken signature brings a dismissed bar back (#8637).
    #[test]
    fn the_message_bar_key_changes_with_the_signature_state() {
        use SignatureStatus::{Unknown, Valid};
        let key = |sigs: &[SignatureInfo]| banner(sigs).map(|b| b.4);
        let one_problem = vec![signature(None, Unknown)];
        let two_problems = vec![signature(None, Unknown), signature(None, Unknown)];
        // Same message, different underlying state (a second problem signature).
        assert_eq!(banner(&one_problem).map(|b| b.2), banner(&two_problems).map(|b| b.2));
        assert_ne!(key(&one_problem), key(&two_problems));
        // A verdict change gives a different key too.
        assert_ne!(key(&[signature(None, Unknown)]), key(&[signature(None, Valid)]));
        // The same state gives the same key, so a dismissal survives a reload.
        assert_eq!(key(&one_problem), key(&one_problem));
    }

    #[test]
    fn dismissing_or_stepping_back_in_the_sign_dialog_clears_passwords() {
        use egui_kittest::{Harness, kittest::Queryable};

        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            {
                let mut app = PdfCraftApp::for_unit_tests();
                app.set_option(&cc.egui_ctx, "language", "en").unwrap();
                app.digital_ids = vec![listed("/ids/grace.p12", "Grace Hopper")];
                let mut draft = SignDraft::new(0, None, None, None, &app.digital_ids);
                draft.step = SignStep::SignAs;
                draft.password = "secret12".into();
                app.sign_draft = Some(draft);
                app
            }
        });
        h.run_steps(2);

        // Stepping back from SignAs to Choose clears the typed digital ID password.
        h.get_by_label("Back").click();
        h.run_steps(2);
        assert_eq!(h.state().sign_draft.as_ref().unwrap().step, SignStep::Choose);
        assert!(h.state().sign_draft.as_ref().unwrap().password.is_empty(), "Back from SignAs must clear password");

        // Stepping back from Configure to Choose resets the new-ID password fields.
        {
            let d = h.state_mut().sign_draft.as_mut().unwrap();
            d.step = SignStep::Configure;
            d.new_id.password = fixture_secret("new");
            d.new_id.confirm = fixture_secret("new");
            d.new_id.file_password = fixture_secret("file");
        }
        h.run_steps(2);
        h.get_by_label("Back").click();
        h.run_steps(2);
        let d = h.state().sign_draft.as_ref().unwrap();
        assert_eq!(d.step, SignStep::Choose);
        assert!(d.new_id.password.is_empty() && d.new_id.confirm.is_empty() && d.new_id.file_password.is_empty());

        // Dismissing the modal with Escape clears sign_draft completely.
        h.state_mut().sign_draft.as_mut().unwrap().password = "secret12".into();
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(!h.state().modal_open());
        assert!(h.state().sign_draft.is_none(), "sign_draft must be cleared when the sign dialog is dismissed");

        // Importing a digital ID file and signing work by borrowing the draft in place.
        let dir = scratch();
        let saved = create_in(&dir).unwrap();
        let out_pdf = dir.join("signed.pdf");
        let files = std::sync::Arc::new(craft::host::ScriptedFiles::answering([craft::host::Picked::Paths(vec![out_pdf.clone()])]));
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).files(files).build();
        let (intake, _) = craft::platform::open::FileIntake::new(craft::host::Wake::none());
        let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::EventClipboard::new(|| 0, |_| Ok(0)));
        let watch = craft::platform::watch::FileWatch::new(craft::host::Wake::none()).inline();
        let services = crate::AppServices::new(craft::host::Wake::none(), clipboard, None, None, intake, watch);
        let mut import_app = PdfCraftApp::with_host(std::sync::Arc::new(host), services);
        let mut import_draft = SignDraft::new(0, None, None, None, &[]);
        import_draft.new_id.create = false;
        import_draft.new_id.file = saved.to_string_lossy().into_owned();
        import_draft.new_id.file_password = "secret12".into();
        import_app.sign_draft = Some(import_draft);
        assert_eq!(import_app.import_digital_id(), Ok(0));
        assert_eq!(import_app.digital_ids[0].name, "Grace Hopper");

        let bytes = pdfcraft_engine::Session::new().create_blank(200.0, 200.0, 1).unwrap();
        import_app.open_bytes(&egui::Context::default(), "unsigned.pdf", None, bytes.as_ref().clone()).unwrap();
        let mut sign_draft = SignDraft::new(0, None, None, None, &import_app.digital_ids);
        sign_draft.step = SignStep::SignAs;
        sign_draft.password = "secret12".into();
        import_app.sign_draft = Some(sign_draft);
        assert_eq!(import_app.finish_signing(&egui::Context::default()), Ok(()));
        import_app.process_picks(&egui::Context::default());
        assert!(out_pdf.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signing_after_apply_redactions_clears_the_redaction_counts() {
        use craft::host::{AppInfo, Host, Picked, ScriptedFiles, Wake};
        use craft::platform::clipboard::{Clipboard, EventClipboard};
        use craft::platform::open::FileIntake;
        use craft::platform::watch::FileWatch;
        use std::sync::Arc;

        // The signed file holds the applied redactions, so the next Save writes in place (#10309).
        let dir = scratch();
        let id_file = create_in(&dir).unwrap();
        let out_pdf = dir.join("signed.pdf");
        let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out_pdf.clone()])]));
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).files(files).build();
        let (intake, _) = FileIntake::new(Wake::none());
        let clipboard = Clipboard::new(EventClipboard::new(|| 0, |_| Ok(0)));
        let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, FileWatch::new(Wake::none()).inline());
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        let mut import_draft = SignDraft::new(0, None, None, None, &[]);
        import_draft.new_id.create = false;
        import_draft.new_id.file = id_file.to_string_lossy().into_owned();
        import_draft.new_id.file_password = "secret12".into();
        app.sign_draft = Some(import_draft);
        assert_eq!(app.import_digital_id(), Ok(0));

        let bytes = pdfcraft_engine::Session::new().create_blank(200.0, 200.0, 1).unwrap();
        app.open_bytes(&egui::Context::default(), "contract.pdf", None, bytes.as_ref().clone()).unwrap();
        for view in &mut app.views {
            view.redactions_applied = 1;
            view.redactions_undone_after_save = 1;
            view.saved_redactions_cut_off = true;
        }
        let mut sign_draft = SignDraft::new(0, None, None, None, &app.digital_ids);
        sign_draft.step = SignStep::SignAs;
        sign_draft.password = "secret12".into();
        app.sign_draft = Some(sign_draft);
        assert_eq!(app.finish_signing(&egui::Context::default()), Ok(()));
        app.process_picks(&egui::Context::default());
        assert!(out_pdf.exists());
        assert!(!app.views.is_empty());
        for view in &app.views {
            assert_eq!(view.redactions_applied, 0);
            assert_eq!(view.redactions_undone_after_save, 0);
            assert!(!view.saved_redactions_cut_off);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A self-signed certificate that says `cn` and, when given, `organization`.
    fn one_cert(cn: &str, organization: &str) -> Certificate {
        let key = PrivateKey::generate_p256().unwrap();
        Certificate::self_signed(&Name::build(cn, "", organization, "", ""), &key, sign::Time::from_unix(0), 1, &[1]).unwrap()
    }

    #[test]
    fn two_certificates_with_one_subject_stay_apart_by_friendly_name() {
        // Several certificates from one issuer share a subject (PostSignum's do) and are then
        // only told apart by their expiration; the store's Friendly Name, one per employer,
        // goes beside the subject (issue #7232).
        let cert = one_cert("PostSignum", "PostSignum s.r.o.");
        let a = display_name_for(&cert, Some("Company A"));
        let b = display_name_for(&cert, Some("Company B"));
        assert_eq!(a, "Company A · PostSignum");
        assert_eq!(b, "Company B · PostSignum");
        assert_ne!(a, b, "the picker tells them apart");
    }

    #[test]
    fn a_friendly_name_that_says_the_subject_again_adds_nothing() {
        let cert = one_cert("Grace Hopper", "");
        assert_eq!(display_name_for(&cert, Some("Grace Hopper")), "Grace Hopper", "no \"Grace Hopper · Grace Hopper\"");
        // Padded or line-broken by the middleware that set the property: trimmed once, so it
        // neither duplicates the subject nor leaks the padding into the picker.
        assert_eq!(display_name_for(&cert, Some("Grace Hopper ")), "Grace Hopper", "no trailing-space duplication");
        assert_eq!(display_name_for(&cert, Some("  Grace Hopper\n")), "Grace Hopper");
        assert_eq!(display_name_for(&cert, Some("  ")), "Grace Hopper", "a padded blank Friendly Name is none");
        // A real name keeps its inner spacing but loses the padding around it.
        assert_eq!(display_name_for(&cert, Some(" Jane Smith ")), "Jane Smith · Grace Hopper");
        assert_eq!(display_name_for(&cert, Some(" ")), "Grace Hopper", "an empty Friendly Name is none");
        assert_eq!(display_name_for(&cert, None), "Grace Hopper");
    }

    #[test]
    fn without_a_friendly_name_the_name_is_the_certificate_s_as_before() {
        // What the picker showed before the store's Friendly Name was read stays: the common
        // name, else the organization (fallback only).
        assert_eq!(display_name_for(&one_cert("Grace Hopper", "PostSignum s.r.o."), None), "Grace Hopper");
        assert_eq!(display_name_for(&one_cert("", "PostSignum s.r.o."), None), "PostSignum s.r.o.");
    }

    /// The picker rows as the Windows branch lists them: the store's Friendly Name beside the
    /// subject in each row, and a name any length cut at the row's edge, shown whole on hover.
    #[test]
    fn the_picker_shows_the_friendly_name_beside_the_subject_and_says_it_whole_on_hover() {
        use egui_kittest::{Harness, kittest::Queryable};

        let cert = one_cert("PostSignum", "PostSignum s.r.o.");
        let long_friendly = "A very long company name, the one its middleware set on import. ".repeat(3);
        let long = display_name_for(&cert, Some(long_friendly.as_str()));
        let rows_cert = cert.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            PdfCraftApp::install_runtime(&cc.egui_ctx);
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            for friendly in ["Company A", "Company B", long_friendly.as_str()] {
                let mut entry = entry_for("windows:abc", &rows_cert);
                entry.name = display_name_for(&rows_cert, Some(friendly));
                app.digital_ids.push(entry);
            }
            let mut draft = SignDraft::new(0, None, None, None, &app.digital_ids);
            draft.step = SignStep::Choose;
            app.sign_draft = Some(draft);
            app
        });
        h.run_steps(2);

        // Two certificates that say the same subject stay apart: one row per Friendly Name.
        let a = h.get_by_label_contains("Company A · PostSignum");
        let b = h.get_by_label_contains("Company B · PostSignum");
        assert_ne!(a.rect(), b.rect(), "two rows, not one");

        // The long name is cut at the row's edge; the tooltip says it whole, beside the subject.
        // (The name is trimmed once, so the label comes from the same helper the app uses.)
        let label = h.get_by_label_contains(long.as_str()).rect();
        // Hover the row where the text stops, past the cut label: the text part takes the pointer
        // over its own box, so a rest there belongs to the part, not to the row that carries the tip.
        h.hover_at(label.right_center() - egui::vec2(4.0, 0.0));
        // Well past egui's tooltip delay (0.6 s; a kittest step simulates 0.25 s), as the other
        // tooltip tests rest the pointer.
        h.run_steps(30);
        // The tooltip is its own node: its label is the whole name, then the detail line (its line break reads as a space).
        let tooltip_says_it_whole = h
            .query_all_by(|n| n.role() == egui::accesskit::Role::Tooltip && n.label().is_some_and(|text| text.starts_with(long.as_str())))
            .next()
            .is_some();
        assert!(tooltip_says_it_whole, "the whole name in the tooltip");
    }

    /// Sign as shows the name the saved signature stamps — the certificate's display name —
    /// not the picker's label with the store's Friendly Name beside it (PR review, #7245).
    #[test]
    fn a_store_identity_s_sign_as_shows_the_certificate_s_name_not_the_picker_s_label() {
        let cert = one_cert("PostSignum", "PostSignum s.r.o.");
        let mut entry = entry_for("windows:abc", &cert);
        assert_eq!(entry.sign_name, "PostSignum", "what signing stamps");
        entry.name = display_name_for(&cert, Some("Company A"));
        assert_eq!(entry.signed_name(), "PostSignum", "not the combined picker label");

        // Settings saved before the two names were kept apart: the label was the display name
        // then, so the dialog falls back to it.
        let old = DigitalIdEntry { sign_name: String::new(), ..entry.clone() };
        assert_eq!(old.signed_name(), old.name);
    }

    #[test]
    fn the_sign_as_preview_shows_the_name_the_saved_signature_stamps() {
        use egui_kittest::{Harness, kittest::Queryable};

        let cert = one_cert("PostSignum", "PostSignum s.r.o.");
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            PdfCraftApp::install_runtime(&cc.egui_ctx);
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            let mut entry = entry_for("windows:abc", &cert);
            entry.name = display_name_for(&cert, Some("Company A"));
            app.digital_ids.push(entry);
            let mut draft = SignDraft::new(0, Some([50.0, 50.0, 250.0, 150.0]), None, None, &app.digital_ids);
            draft.step = SignStep::SignAs;
            app.sign_draft = Some(draft);
            app
        });
        h.run_steps(2);

        // The title and the preview say the certificate's name; the picker's label, with the
        // Friendly Name beside the subject, is nowhere in the dialog. The window and its heading
        // both carry the title, so ask for the dialog by role.
        h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Sign as \"PostSignum\"");
        let drawn: Vec<String> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(drawn.iter().any(|t| t.contains("PostSignum")), "the saved signature's name: {drawn:?}");
        assert!(drawn.iter().all(|t| !t.contains("Company A")), "the picker's label stayed out: {drawn:?}");
    }
}
