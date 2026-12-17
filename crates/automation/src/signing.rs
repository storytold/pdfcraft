//! Signature tools: list and validate signatures, create a self-signed digital ID, sign a
//! document, and manage trusted certificates. Rectangles are points from the top-left of the
//! displayed page.

use std::io::Read;

use pdfcraft_engine::js::SignEvent;
use pdfcraft_engine::sign::{self, Certificate, DigitalId, Modification, Name, PrivateKey};
use pdfcraft_engine::{Edit, SignOptions, SignatureInfo, SignatureStatus};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError, failed, write_atomic};

/// The name the EU Trusted List file is loaded under (`sign_trust eu_trusted_list`).
const EU_LIST: &str = "EU Trusted List";

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::InvalidArgs(m.into())
}

/// Seconds since 1970 → a DER time.
fn time(secs: i64) -> sign::Time {
    sign::Time::from_unix(secs)
}

/// The longest label `sign_document` takes (characters): a label is a few words.
const MAX_LABEL_CHARS: usize = 200;

/// `appearance`: which items the visible signature shows; those not given keep the default
/// (name, date and labels on; reason, location and distinguished name off).
fn appearance_arg(v: &Value) -> Result<sign::Appearance> {
    const KEYS: &str = "name, date, reason, location, distinguished_name, labels";
    let o = v.as_object().ok_or_else(|| bad(format!("appearance must be an object of true/false items ({KEYS})")))?;
    let mut shown = sign::Appearance::default();
    for (key, value) in o {
        let on = value.as_bool().ok_or_else(|| bad(format!("appearance.{key} must be true or false")))?;
        let item = match key.as_str() {
            "name" => &mut shown.name,
            "date" => &mut shown.date,
            "reason" => &mut shown.reason,
            "location" => &mut shown.location,
            "distinguished_name" => &mut shown.distinguished_name,
            "labels" => &mut shown.labels,
            other => return Err(bad(format!("unknown appearance item {other:?} ({KEYS})"))),
        };
        *item = on;
    }
    Ok(shown)
}

/// `labels`: the words of the visible signature's labels; those not given keep the English. Each
/// must be drawable in the signature's font. Nobody sees a preview here, so a label it can't draw
/// is refused even when this signature doesn't show it.
fn labels_arg(v: &Value) -> Result<sign::AppearanceLabels> {
    const KEYS: &str = "signed_by, distinguished_name, reason, location, date";
    let o = v.as_object().ok_or_else(|| bad(format!("labels must be an object of strings ({KEYS})")))?;
    let mut labels = sign::AppearanceLabels::default();
    for (key, value) in o {
        let text = value.as_str().ok_or_else(|| bad(format!("labels.{key} must be a string")))?;
        if text.chars().count() > MAX_LABEL_CHARS {
            return Err(bad(format!("labels.{key} is longer than {MAX_LABEL_CHARS} characters")));
        }
        let label = match key.as_str() {
            "signed_by" => &mut labels.signed_by,
            "distinguished_name" => &mut labels.distinguished_name,
            "reason" => &mut labels.reason,
            "location" => &mut labels.location,
            "date" => &mut labels.date,
            other => return Err(bad(format!("unknown label {other:?} ({KEYS})"))),
        };
        *label = text.to_string();
    }
    if let Some((field, c)) = labels.first_undrawable() {
        return Err(bad(format!(
            "labels.{field}: {}",
            pdfcraft_engine::undrawable_message(&format!("the {field} label of the visible signature"), c)
        )));
    }
    Ok(labels)
}

pub(crate) fn cert_json(c: &Certificate) -> Value {
    json!({
        "name": c.display_name(),
        "subject": c.subject.display(),
        "issuer": c.issuer.display(),
        "email": c.subject.email(),
        "serial": c.serial_hex(),
        "valid_from": c.not_before.to_string(),
        "valid_to": c.not_after.to_string(),
        "key": c.public_key.describe(),
        "self_signed": c.is_self_signed(),
        "sha256": c.fingerprint(),
    })
}

impl Automation {
    fn sig_json(&self, a: &Args, s: &SignatureInfo) -> Result<Value> {
        let doc = self.doc(a)?;
        let rect = match (s.page, s.rect) {
            (Some(p), Some(r)) if s.visible => doc.info.pages.get(p).map(|pi| {
                let (a0, a1) = (pi.user_to_view(r[0] as f32, r[3] as f32), pi.user_to_view(r[2] as f32, r[1] as f32));
                json!([a0[0].min(a1[0]), a0[1].min(a1[1]), a0[0].max(a1[0]), a0[1].max(a1[1])])
            }),
            _ => None,
        };
        let (modification, changes) = match &s.modification {
            Modification::None => ("none", Vec::new()),
            Modification::Allowed(c) => ("allowed", c.clone()),
            Modification::Disallowed(c) => ("disallowed", c.clone()),
        };
        Ok(json!({
            "field": s.field,
            "signed": s.signed,
            "read_only": s.read_only,
            "status": if !s.signed { "unsigned" } else { match s.status { SignatureStatus::Valid => "valid", SignatureStatus::Unknown => "unknown", SignatureStatus::Invalid => "invalid" } },
            "summary": s.summary(),
            "signer": s.signer,
            "certificate": s.certificate.as_ref().map(cert_json),
            "chain": s.chain.iter().skip(1).map(cert_json).collect::<Vec<_>>(),
            "date": s.date,
            "reason": s.reason,
            "location": s.location,
            "contact": s.contact,
            "certify": s.certify,
            "page": s.page.map(|p| p + 1),
            "rect": rect,
            "visible": s.visible,
            "verdict_shown": s.verdict_shown,
            "revision": s.revision,
            "sub_filter": s.sub_filter,
            "algorithm": s.algorithm,
            "timestamp": s.timestamp,
            "timestamp_time": s.timestamp_time.map(|t| t.to_string()),
            "modification": modification,
            "changes": changes,
            // Scripts read this, so the sentences stay in English, whatever the interface reads in.
            "details": s.details.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
        }))
    }

    pub(crate) fn sign_list(&self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let list: Vec<Value> = doc.signatures.iter().map(|s| self.sig_json(a, s)).collect::<Result<_>>()?;
        let signed = doc.signatures.iter().filter(|s| s.signed).count();
        let all_valid = signed > 0 && doc.signatures.iter().filter(|s| s.signed).all(|s| s.status == SignatureStatus::Valid);
        Ok(json!({ "count": list.len(), "signed": signed, "all_valid": all_valid, "signatures": list }))
    }

    pub(crate) fn sign_id_create(&mut self, a: &Args) -> Result<Value> {
        let name = a.str("name")?.trim().to_string();
        if name.is_empty() {
            return Err(bad("name must not be empty"));
        }
        let password = a.str("password")?;
        if password.chars().count() < sign::pkcs12::MIN_PASSWORD_CHARS {
            return Err(bad(format!("the password must have at least {} characters", sign::pkcs12::MIN_PASSWORD_CHARS)));
        }
        let path = self.resolve(a.str("path")?, true)?;
        let key = match a.opt_str("key")?.unwrap_or("rsa2048") {
            "rsa2048" => PrivateKey::generate_rsa(2048),
            "rsa3072" => PrivateKey::generate_rsa(3072),
            "rsa4096" => PrivateKey::generate_rsa(4096),
            "p256" => PrivateKey::generate_p256(),
            other => return Err(bad(format!("unknown key {other:?} (rsa2048, rsa3072, rsa4096, p256)"))),
        }
        .map_err(failed)?;
        let dn = Name::build(
            &name,
            a.opt_str("unit")?.unwrap_or(""),
            a.opt_str("organization")?.unwrap_or(""),
            a.opt_str("email")?.unwrap_or(""),
            a.opt_str("country")?.unwrap_or(""),
        );
        let years = a.opt_int("years")?.unwrap_or(5).clamp(1, 50) as u32;
        let now = self.session.now_secs();
        let serial = sign::keys::DigestAlg::Sha256.digest(&[name.as_bytes(), &now.to_be_bytes()])[..8].to_vec();
        let cert = Certificate::self_signed(&dn, &key, time(now), years, &serial).map_err(failed)?;
        let id = DigitalId { key, certificate: cert, chain: Vec::new(), friendly_name: Some(name) };
        let p12 = sign::pkcs12::write(&id, password).map_err(failed)?;
        write_atomic(&path, &p12)?;
        Ok(json!({ "path": path.to_string_lossy(), "certificate": cert_json(&id.certificate) }))
    }

    /// The digital ID `id` names: a .p12/.pfx file opened with `password`, or an OS key store
    /// identity (`keychain:` on macOS, `windows:` on Windows).
    fn open_id(&self, a: &Args) -> Result<DigitalId> {
        // A macOS Keychain identity: "keychain:<fingerprint>" or "keychain:<common name>".
        if let Some(r) = a.str("id")?.strip_prefix("keychain:") {
            #[cfg(target_os = "macos")]
            return sign::keychain::find(&format!("keychain:{r}")).map_err(failed);
            #[cfg(not(target_os = "macos"))]
            return Err(failed(format!("keychain:{r}: Keychain identities are only available on macOS")));
        }
        if let Some(r) = a.str("id")?.strip_prefix("windows:") {
            #[cfg(target_os = "windows")]
            return sign::windows::find(&format!("windows:{r}")).map_err(failed);
            #[cfg(not(target_os = "windows"))]
            return Err(failed(format!("windows:{r}: Windows certificate store identities are only available on Windows")));
        }
        let path = self.resolve(a.str("id")?, false)?;
        let bytes = crate::read_input(&path)?;
        sign::pkcs12::open(&bytes, a.opt_str("password")?.unwrap_or("")).map_err(|e| match e {
            sign::SignError::WrongPassword => bad("the digital ID password is incorrect"),
            e => failed(e),
        })
    }

    /// `sign_document`: sign the document with a digital ID into `out`, visibly (in a field or a
    /// rectangle) or not, running a dynamic form's signing scripts around it.
    pub(crate) fn sign_document(&mut self, a: &Args) -> Result<Value> {
        let id = self.open_id(a)?;
        let doc = self.doc(a)?;
        let doc_id = doc.id;
        let field = a.opt_str("field")?.map(str::to_string);
        let page = match a.opt_int("page")? {
            Some(p) if p >= 1 && (p as usize) <= doc.info.pages.len() => p as usize - 1,
            Some(p) => return Err(bad(format!("page {p} does not exist"))),
            None => 0,
        };
        let rect = match a.nums::<4>("rect")? {
            Some(r) => {
                let p = doc.info.pages.get(page).ok_or_else(|| bad("the document has no page to put the signature on"))?;
                let (u0, u1) = (p.view_to_user(r[0] as f32, r[1] as f32), p.view_to_user(r[2] as f32, r[3] as f32));
                let u = [u0[0].min(u1[0]) as f64, u0[1].min(u1[1]) as f64, u0[0].max(u1[0]) as f64, u0[1].max(u1[1]) as f64];
                if u[2] - u[0] < 4.0 || u[3] - u[1] < 4.0 {
                    return Err(bad("the signature rectangle is too small"));
                }
                Some(u)
            }
            None => None,
        };
        let certify = match a.get("certify") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(match s.as_str() {
                "no_changes" => 1,
                "form_fill" => 2,
                "comments" => 3,
                other => return Err(bad(format!("unknown certify level {other:?} (no_changes, form_fill, comments)"))),
            }),
            Some(v) => Some(v.as_u64().filter(|n| (1..=3).contains(n)).ok_or_else(|| bad("certify must be 1, 2 or 3"))? as u8),
        };
        let graphic = match a.get("graphic") {
            None | Some(Value::Null) => None,
            Some(g) if rect.is_none() && field.is_none() => return Err(bad(format!("graphic {g} needs a visible signature: pass rect or field"))),
            Some(g) => Some(self.signature_graphic(g)?),
        };
        let visible = rect.is_some() || field.is_some();
        let appearance = match a.get("appearance") {
            None | Some(Value::Null) => sign::Appearance::default(),
            Some(_) if !visible => return Err(bad("appearance needs a visible signature: pass rect or field")),
            Some(v) => appearance_arg(v)?,
        };
        let appearance_labels = match a.get("labels") {
            None | Some(Value::Null) => sign::AppearanceLabels::default(),
            Some(_) if !visible => return Err(bad("labels needs a visible signature: pass rect or field")),
            Some(v) => labels_arg(v)?,
        };
        let out = self.resolve(a.str("out")?, true)?;
        // A dynamic form's signing scripts run only when asked: what preSign changes is signed,
        // and the caller hasn't seen it. What they changed is listed.
        let run_scripts = a.opt_bool("run_form_scripts")?.unwrap_or(false);
        // Every argument is read before the preSign scripts change anything, so a bad one is
        // refused with the document as it was.
        let reason = a.opt_str("reason")?.map(str::to_string);
        let location = a.opt_str("location")?.map(str::to_string);
        let contact = a.opt_str("contact")?.map(str::to_string);
        let signing = field.clone();
        let scripted = signing.as_deref().is_some_and(|f| {
            self.session.sign_event_scripted(doc_id, f, SignEvent::Before) || self.session.sign_event_scripted(doc_id, f, SignEvent::After)
        });
        // Each field's value and whether it is read-only, to tell what the preSign scripts changed.
        let values = |me: &Automation| -> std::collections::BTreeMap<String, (Vec<String>, bool)> {
            me.session.get(doc_id).map(|d| d.form.iter().map(|f| (f.name.clone(), (f.value.clone(), f.read_only()))).collect()).unwrap_or_default()
        };
        let was = values(self);
        let before = match &signing {
            Some(f) if run_scripts => self.session.run_sign_event(doc_id, f, SignEvent::Before).map_err(failed)?,
            _ => false,
        };
        let changed: Vec<Value> = if before {
            values(self)
                .into_iter()
                .filter(|(name, now)| was.get(name) != Some(now))
                .map(|(name, (value, read_only))| {
                    let (old, old_ro) = was.get(&name).cloned().unwrap_or_default();
                    json!({ "field": name, "before": old, "after": value, "read_only_before": old_ro, "read_only": read_only })
                })
                .collect()
        } else {
            Vec::new()
        };
        let opts =
            SignOptions { field, page, rect, reason, location, contact, certify, appearance, appearance_labels, graphic, ..SignOptions::default() };
        let signed = self.session.sign(doc_id, &id, opts).map_err(|e| match e {
            // A graphic the signer refuses is the caller's to fix.
            pdfcraft_engine::EditError::Sign(m) if m.starts_with("the signature graphic") => bad(m),
            e => failed(e),
        });
        let signed = match signed {
            Ok(s) => s,
            Err(e) => {
                // Not signed: what the preSign scripts did is taken back.
                if before {
                    let _ = self.session.undo(doc_id);
                    let _ = self.session.take_js_output(doc_id);
                }
                return Err(e);
            }
        };
        if let Err(e) = write_atomic(&out, &signed) {
            // Not saved, so not signed: what the preSign scripts did is taken back too.
            if before {
                let _ = self.session.undo(doc_id);
                let _ = self.session.take_js_output(doc_id);
            }
            return Err(e);
        }
        let path = out.to_string_lossy().into_owned();
        self.session.mark_signed(doc_id, signed.clone(), Some(path.clone())).map_err(failed)?;
        // Then its postSign scripts; what they change is a change after signing, not saved yet.
        // The file is signed and saved by now: a postSign step that fails is reported, not an error.
        let (after, after_error) = match &signing {
            Some(f) if run_scripts => match self.session.run_sign_event(doc_id, f, SignEvent::After) {
                Ok(ran) => (ran, None),
                Err(e) => (true, Some(format!("the postSign step couldn't finish: {e}"))),
            },
            _ => (false, None),
        };
        let mut scripts = self.session.take_js_output(doc_id);
        scripts.errors.extend(after_error);
        let doc = self.doc(a)?;
        let newest = doc.signatures.iter().filter(|s| s.signed).max_by_key(|s| s.revision).cloned();
        let mut result = json!({ "path": path, "bytes": signed.len(), "signature": newest.map(|s| self.sig_json(a, &s)).transpose()? });
        if before || after {
            result["form_scripts"] = json!({
                "before_signing": before,
                "after_signing": after,
                "changed": changed,
                "alerts": scripts.alerts.iter().map(crate::a11y::form_tools::alert_json).collect::<Vec<_>>(),
                "errors": scripts.errors,
                "unsaved_changes": self.doc(a)?.dirty,
            });
        } else if scripted {
            result["form_scripts"] = json!({ "skipped": true, "why": "the field has signing scripts; pass run_form_scripts: true to run them" });
        }
        Ok(result)
    }

    /// `{"image": path}` (PNG or JPEG), `{"text": name}` (typed in the script font) or
    /// `{"strokes": [[[x, y], …], …]}` (y up; the drawing pad is 1 wide).
    fn signature_graphic(&self, g: &Value) -> Result<sign::Graphic> {
        let kinds = "graphic must be an object with exactly one of image (a PNG or JPEG path), text, or strokes";
        let Some(o) = g.as_object().filter(|o| o.len() == 1) else { return Err(bad(kinds)) };
        if let Some(path) = o.get("image") {
            let path = self.resolve(path.as_str().ok_or_else(|| bad("graphic.image must be a path"))?, false)?;
            let file = std::fs::File::open(&path).map_err(|e| bad(format!("graphic.image {}: {e}", path.display())))?;
            return Ok(pdfcraft_engine::SignatureImage::read(file).map_err(|e| bad(e.to_string()))?.graphic());
        }
        if let Some(text) = o.get("text") {
            let text = text.as_str().ok_or_else(|| bad("graphic.text must be a string"))?;
            // Nobody sees a preview here: refuse what the script font and its fallback would leave out.
            if let Some(c) = pdfcraft_engine::script_missing(text) {
                return Err(bad(format!(
                    "the signature script font can't draw \"{}\" (U+{:04X}) in graphic.text; type it in Latin, Cyrillic or Greek letters, or pass graphic.image instead",
                    c.escape_debug(),
                    u32::from(c)
                )));
            }
            return pdfcraft_engine::typed_signature_graphic(text).ok_or_else(|| {
                bad(format!(
                    "graphic.text {text:?} has nothing the script font can draw (at most {} characters)",
                    pdfcraft_engine::MAX_SIGNATURE_CHARS
                ))
            });
        }
        if let Some(strokes) = o.get("strokes") {
            let strokes: Vec<Vec<[f64; 2]>> =
                serde_json::from_value(strokes.clone()).map_err(|e| bad(format!("graphic.strokes must be strokes of [x, y] points: {e}")))?;
            return Ok(sign::Graphic::Strokes(strokes));
        }
        Err(bad(kinds))
    }

    pub(crate) fn sign_trust(&mut self, a: &Args) -> Result<Value> {
        // Every argument is read and checked first, so a bad one changes nothing, and the changes
        // are applied together: the open documents are revalidated once, not once per change.
        let clear = a.opt_bool("clear")?.unwrap_or(false);
        let mut certs: Vec<Certificate> = if clear { Vec::new() } else { self.session.trusted_certificates().to_vec() };
        // Which certificates are already in, by their bytes: a set, so a bundle of many distinct
        // certificates isn't compared against every one before it.
        let mut known: std::collections::HashSet<Vec<u8>> = certs.iter().map(|c| c.raw.clone()).collect();
        let paths: Vec<String> = match a.get("paths") {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .ok_or_else(|| bad("paths must be an array"))?
                .iter()
                .map(|p| p.as_str().map(str::to_string).ok_or_else(|| bad("paths must be strings")))
                .collect::<Result<_>>()?,
        };
        let certs_changed = clear || !paths.is_empty();
        for p in paths {
            let path = self.resolve(&p, false)?;
            let bytes = crate::read_input(&path)?;
            let lower = p.to_ascii_lowercase();
            let found = if lower.ends_with(".p12") || lower.ends_with(".pfx") {
                let id = sign::pkcs12::open(&bytes, a.opt_str("password")?.unwrap_or("")).map_err(failed)?;
                std::iter::once(id.certificate).chain(id.chain).collect()
            } else {
                sign::x509::load_certificates(&bytes).map_err(failed)?
            };
            for c in found {
                if known.insert(c.raw.clone()) {
                    certs.push(c);
                }
            }
        }
        // The trust list, off until asked for. `None`: not mentioned, left alone.
        let eu_list = match a.get("eu_trusted_list") {
            None => None,
            Some(Value::Bool(false) | Value::Null) => Some(None),
            Some(Value::String(p)) => {
                let path = self.resolve(p, false)?;
                // One byte more than allowed is read, so an oversize file (or one that grows, or a
                // device) is refused by `from_bytes` instead of being read whole.
                let mut bytes = Vec::new();
                std::fs::File::open(&path)
                    .and_then(|f| f.take(sign::trust::MAX_LIST_BYTES as u64 + 1).read_to_end(&mut bytes))
                    .map_err(|e| failed(format!("{}: {e}", path.display())))?;
                Some(Some(sign::trust::TrustList::from_bytes(EU_LIST, &bytes).map_err(failed)?))
            }
            Some(_) => return Err(bad("eu_trusted_list must be the path of a trust list file, or false")),
        };
        if certs_changed || eu_list.is_some() {
            self.session.update_trust(|trust| {
                if certs_changed {
                    trust.certs = certs;
                }
                match eu_list {
                    Some(Some(list)) => trust.add_list(list),
                    Some(None) => trust.remove_list(EU_LIST),
                    None => {}
                }
            });
        }
        Ok(json!({
            "trusted": self.session.trusted_certificates().iter().map(cert_json).collect::<Vec<_>>(),
            "trust_lists": self.session.trust_lists().iter().map(|l| json!({ "name": l.name, "certificates": l.certs.len() })).collect::<Vec<_>>(),
        }))
    }
}

impl Automation {
    pub(crate) fn sign_removable(&self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::clear_signature::{Kind, Target, said};
        let doc = self.doc(a)?;
        let list = self.session.removable_signatures(doc.id).map_err(failed)?;
        let items: Vec<Value> = list
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let (kind, certify) = match r.kind {
                    Kind::Digital => ("digital", None),
                    Kind::Certification(p) => ("certification", Some(p)),
                    Kind::DocumentTimestamp => ("document_timestamp", None),
                    Kind::Visual { initials: false } => ("visual", None),
                    Kind::Visual { initials: true } => ("visual_initials", None),
                };
                let annotation = match r.target {
                    // 1-based, as comment_list and comment_delete number them.
                    Target::Annotation { page, index } => Some(json!({ "page": page + 1, "index": index + 1 })),
                    _ => None,
                };
                json!({
                    "item": i,
                    "kind": kind,
                    "certify": certify,
                    "field": r.field,
                    "annotation": annotation,
                    "page": r.page.map(|p| p + 1),
                    "signer": r.signer,
                    "date": r.date,
                    "status": r.status.map(|s| match s { SignatureStatus::Valid => "valid", SignatureStatus::Unknown => "unknown", SignatureStatus::Invalid => "invalid" }),
                    "revision": r.revision,
                    "removable": r.blocked.is_none(),
                    "blocked": r.blocked.as_ref().map(|b| said(b.wording())),
                    "effects": r.effects.iter().map(|e| said(e.wording())).collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(json!({ "count": items.len(), "items": items }))
    }

    /// Remove one signature listed by `sign_removable`, by `field` or by `item`. Undoable; the
    /// file on disk changes only when the document is saved (doc_save, preferably to a new path).
    pub(crate) fn sign_clear(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::clear_signature::{Kind, Target, said};
        let id = self.doc(a)?.id;
        let list = self.session.removable_signatures(id).map_err(failed)?;
        let chosen = match (a.opt_str("field")?, a.opt_int("item")?) {
            (Some(f), None) => list.iter().find(|r| r.field.as_deref() == Some(f)).ok_or_else(|| {
                failed(format!("{f:?} has no signature to remove (see sign_removable; an unsigned field can be deleted with form_delete_field)"))
            })?,
            (None, Some(i)) => usize::try_from(i)
                .ok()
                .and_then(|i| list.get(i))
                .ok_or_else(|| bad(format!("item {i} is not in sign_removable's list ({} items)", list.len())))?,
            _ => return Err(bad("give either field or item (from sign_removable)")),
        };
        if let Some(b) = &chosen.blocked {
            return Err(failed(said(b.wording())));
        }
        let keep_field = a.opt_bool("keep_field")?.unwrap_or(false);
        let edit = match (&chosen.target, &chosen.kind) {
            (Target::Field(f), _) => Edit::ClearSignature { field: f.clone(), remove_field: !keep_field },
            (Target::Annotation { page, index }, Kind::Visual { .. }) => Edit::DeleteAnnotation { page: *page, index: *index },
            _ => return Err(failed("this signature can't be removed on its own")),
        };
        let effects: Vec<String> = chosen.effects.iter().map(|e| said(e.wording())).collect();
        let mut out = self.apply(a, edit)?;
        out["effects"] = json!(effects);
        out["signed"] = json!(self.doc(a)?.is_signed());
        Ok(out)
    }
}
