//! Opening a document: preparing it away from the session, then registering it.

use std::sync::{Arc, OnceLock};

use pdfcraft_cos::{SaveOptions, write_incremental};
use pdfcraft_render::{DocInfo, OpenError, RenderConfig, RenderPool, inspect};

use crate::history::{AsOpened, Editor, Keys, TextBlocksCache};
use crate::{
    AppearanceCache, DocId, Document, Session, StatusCaptions, TrustStore, XFA_SCRIPTS_OFF, XfaLayout, display_bytes, display_config,
    editor_signatures, guard, info_fields, js, note_warnings, print_preview_layers, recovered_render_password, render_threads, same_pages, xfa,
    xfa_layout, xfa_values_from_datasets,
};

/// Immutable session state needed while a document is prepared away from its owning thread.
#[derive(Clone)]
pub struct OpenContext {
    now: Option<i64>,
    js_off: bool,
    trust: Arc<TrustStore>,
    highlight: bool,
    captions: Arc<StatusCaptions>,
    xfa_time_scale: u32,
}

/// A fully prepared document that has not yet been registered in a session.
pub struct PreparedDocument {
    document: Document,
}

struct DocumentOpenData<'a> {
    name: String,
    path: Option<String>,
    bytes: Arc<Vec<u8>>,
    info: DocInfo,
    structure: Result<Result<pdfcraft_cos::Document, pdfcraft_cos::CosError>, Box<dyn std::any::Any + Send>>,
    render_password: Option<String>,
    password: Option<&'a str>,
    xfa: Option<XfaLayout>,
    /// The file as read, when opening appended revisions to it ([`crate::history::AsOpened`]).
    as_opened: Option<AsOpened>,
}

/// Why a file the renderer can't open doesn't open, when the document model found it encrypted:
/// a damaged file that needs a password needs the password first, and encryption the model can't
/// read is named as the model names it (the security handler, say, `/Filter /Adobe.PubSec`), not
/// as the renderer's parser reports it. Anything else is the renderer's verdict.
fn security_verdict(render: OpenError, cos: &std::thread::Result<Result<pdfcraft_cos::Document, pdfcraft_cos::CosError>>) -> OpenError {
    use pdfcraft_cos::CosError;
    match (render, cos) {
        (OpenError::Invalid(_) | OpenError::Unsupported(_), Ok(Err(CosError::NeedsPassword))) => OpenError::NeedsPassword,
        (OpenError::Invalid(_) | OpenError::Unsupported(_), Ok(Err(CosError::WrongPassword))) => OpenError::WrongPassword,
        (OpenError::Invalid(_) | OpenError::Unsupported(_), Ok(Err(CosError::Security(why)))) => {
            OpenError::Unsupported(format!("PdfCraft can't decrypt this document: {why}"))
        }
        (render, _) => render,
    }
}

impl OpenContext {
    /// This context with Highlight fields `on`, which the document's scripts read as
    /// `app.runtimeHighlight` while it opens. A new document opens with the remembered setting
    /// while the session keeps the one of the document in front, which its scripts read.
    pub fn with_highlight(mut self, on: bool) -> Self {
        self.highlight = on;
        self
    }

    /// Prepare a document without mutating the session that supplied this context.
    pub fn prepare_open(
        &self,
        name: impl Into<String>,
        path: Option<String>,
        bytes: Arc<Vec<u8>>,
        password: Option<&str>,
    ) -> Result<PreparedDocument, OpenError> {
        let name = name.into();
        guard(|| Session::prepare_open_unguarded(self, name, path, bytes, password))
            .unwrap_or_else(|m| Err(OpenError::Invalid(format!("reading it failed unexpectedly ({m})"))))
    }
}

impl Session {
    /// Snapshot the session state that affects open-time scripts, dates and signature trust.
    pub fn open_context(&self) -> OpenContext {
        OpenContext {
            now: self.now(),
            js_off: self.js_off,
            trust: self.trust.clone(),
            highlight: self.field_highlight,
            captions: self.captions.clone(),
            xfa_time_scale: self.xfa_time_scale.unwrap_or(1),
        }
    }

    /// Prepare a document without adding it to this session.
    pub fn prepare_open(
        &self,
        name: impl Into<String>,
        path: Option<String>,
        bytes: Arc<Vec<u8>>,
        password: Option<&str>,
    ) -> Result<PreparedDocument, OpenError> {
        self.open_context().prepare_open(name, path, bytes, password)
    }

    /// Register a prepared document. This is the only open step that mutates the session.
    pub fn commit_open(&mut self, prepared: PreparedDocument) -> DocId {
        self.next_id += 1;
        let id = DocId(self.next_id);
        let mut document = prepared.document;
        document.id = id;
        // Trust or the interface language may have changed while it was prepared on another
        // thread.
        if !Arc::ptr_eq(&document.trust, &self.trust) {
            document.captions = self.captions.clone();
            Self::revalidate(&mut document, self.trust.clone());
        } else if *document.captions != *self.captions {
            Self::draw_captions(&mut document, self.captions.clone());
        }
        self.docs.push(document);
        self.run_open_scripts(id);
        id
    }

    /// Synchronous convenience API used by the CLI and automation.
    pub fn open(&mut self, name: impl Into<String>, path: Option<String>, bytes: Arc<Vec<u8>>, password: Option<&str>) -> Result<DocId, OpenError> {
        let prepared = self.prepare_open(name, path, bytes, password)?;
        Ok(self.commit_open(prepared))
    }

    /// What [`OpenContext::prepare_open`] runs inside its panic guard: read, decrypt and lay out
    /// the document, and run an XFA form's opening scripts.
    fn prepare_open_unguarded(
        context: &OpenContext,
        name: String,
        path: Option<String>,
        bytes: Arc<Vec<u8>>,
        password: Option<&str>,
    ) -> Result<PreparedDocument, OpenError> {
        let cos = std::panic::catch_unwind(|| pdfcraft_cos::Document::open_with_password(bytes.clone(), password));
        // The renderer authenticates on its own. It cannot use the owner password of R2–R4
        // files, so give it the user password that owner authentication recovers.
        let (info, render_password) = match inspect(bytes.clone(), password) {
            Ok(info) => (info, password.map(str::to_owned)),
            Err(OpenError::WrongPassword) => {
                let user = match &cos {
                    Ok(Ok(d)) => recovered_render_password(d),
                    _ => None,
                };
                let user = user.ok_or(OpenError::WrongPassword)?;
                (inspect(bytes.clone(), Some(&user))?, Some(user))
            }
            Err(e) => return Err(security_verdict(e, &cos)),
        };
        // A dynamic XFA form is a shell around an XML template; lay the template out into real
        // pages and fields so the rest of the engine works on it. The original bytes stay: the
        // laid-out form is one appended revision.
        let opts = SaveOptions { mod_date: context.now.map(pdfcraft_cos::pdf_date), ..SaveOptions::default() };
        // Write `work` as one more revision and reopen it: what the document then is. The notes
        // about damage repaired while reading the file stay with it (Document Properties), once.
        let rebase = |work: &pdfcraft_cos::Document| -> Result<(Arc<Vec<u8>>, DocInfo, pdfcraft_cos::Document), String> {
            let new_bytes = write_incremental(work, &opts).map(Arc::new).map_err(|e| e.to_string())?;
            let new_info = inspect(new_bytes.clone(), render_password.as_deref()).map_err(|e| e.to_string())?;
            let mut new_cos = pdfcraft_cos::Document::open_with_password(new_bytes.clone(), password).map_err(|e| e.to_string())?;
            for line in work.repair_log() {
                if !new_cos.repair_log().contains(line) {
                    new_cos.note_repair(line.clone());
                }
            }
            Ok((new_bytes, new_info, new_cos))
        };
        // The file as read, for its signatures: opening an XFA form may append revisions below.
        let as_read = match (&info.xfa, &cos) {
            (Some(_), Ok(Ok(c))) => Some(AsOpened { cos: c.clone(), bytes: bytes.clone() }),
            _ => None,
        };
        let (bytes, info, cos, xfa) = match (info.xfa, cos) {
            (Some(pdfcraft_render::Xfa::Dynamic), Ok(Ok(cos))) if pdfcraft_xfa::existing_layout(&cos).is_none() => {
                let mut work = cos.clone();
                let laid_out = guard(|| xfa_layout(&mut work))
                    .unwrap_or_else(|m| Err(format!("laying it out failed unexpectedly ({m})")))
                    .and_then(|report| rebase(&work).map(|(b, i, c)| (b, i, c, report)));
                match laid_out {
                    Ok((b, i, c, report)) => (b, i, Ok(Ok(c)), Some(report)),
                    Err(e) => {
                        let mut info = info;
                        info.warnings.push(format!("This dynamic XFA form could not be laid out: {e}"));
                        (bytes, info, Ok(Ok(cos)), None)
                    }
                }
            }
            // A static XFA form, or a dynamic one laid out earlier: its datasets may hold values
            // filled in by another viewer since; give the fields those values.
            (Some(_), Ok(Ok(cos))) => {
                let report = pdfcraft_xfa::existing_layout(&cos);
                let mut work = cos.clone();
                let synced =
                    guard(|| xfa_values_from_datasets(&mut work)).unwrap_or_else(|m| Err(format!("reading its data failed unexpectedly ({m})")));
                match synced {
                    Ok(names) if names.is_empty() => (bytes, info, Ok(Ok(cos)), report),
                    Ok(names) => match rebase(&work) {
                        Ok((b, mut i, c)) => {
                            // The fields were rewritten from the XFA data: say so, and which.
                            let shown: Vec<&str> = names.iter().take(5).map(String::as_str).collect();
                            let more = if names.len() > shown.len() { format!(" and {} more", names.len() - shown.len()) } else { String::new() };
                            i.warnings.push(format!(
                                "{} form field value{} were taken from this form's XFA data (filled in by another viewer): {}{more}",
                                names.len(),
                                if names.len() == 1 { "" } else { "s" },
                                shown.join(", ")
                            ));
                            (b, i, Ok(Ok(c)), report)
                        }
                        Err(e) => {
                            let mut info = info;
                            info.warnings.push(format!("The values in this form's XFA data could not be applied: {e}"));
                            (bytes, info, Ok(Ok(cos)), report)
                        }
                    },
                    Err(e) => {
                        let mut info = info;
                        info.warnings.push(format!("The values in this form's XFA data could not be applied: {e}"));
                        (bytes, info, Ok(Ok(cos)), report)
                    }
                }
            }
            (_, cos) => (bytes, info, cos, None),
        };
        // A laid-out XFA form: its initialize and calculate scripts run now, as on opening in
        // Acrobat; what they change is one more revision, still nothing to save.
        let mut script_output = js::JsOutput::default();
        let mut ran_away = false;
        let xfa_template = match (&xfa, &cos) {
            (Some(_), Ok(Ok(c))) => xfa::template(c),
            _ => None,
        };
        let (bytes, info, cos) = match (&xfa, cos) {
            (Some(_), Ok(Ok(cos))) if !context.js_off => match xfa_template.clone() {
                Some(tpl) => {
                    let mut work = cos.clone();
                    let pages = info.pages.len();
                    let ran = guard(|| {
                        let mut run = xfa::XfaRun {
                            page_count: pages,
                            out: &mut script_output,
                            datasets: None,
                            ran_away: false,
                            highlight: context.highlight,
                            time_scale: context.xfa_time_scale,
                            answers: Default::default(),
                            relaid: false,
                        };
                        let changes = xfa::on_open(&mut work, &tpl, &mut run);
                        if run.ran_away {
                            ran_away = true;
                        }
                        changes
                    })
                    .unwrap_or_else(|m| Err(format!("its scripts failed unexpectedly ({m})")));
                    match ran {
                        Ok(changes) if work.is_modified() => match rebase(&work) {
                            Ok((b, mut i, c)) => {
                                // The file as saved differs from what opening shows: say so.
                                if !changes.is_empty() {
                                    i.warnings.push(format!(
                                        "This form's scripts changed it on opening ({}); saving keeps those changes",
                                        changes.describe()
                                    ));
                                }
                                (b, i, Ok(Ok(c)))
                            }
                            Err(e) => {
                                script_output.errors.push(format!("The form's scripts could not be applied: {e}"));
                                (bytes, info, Ok(Ok(cos)))
                            }
                        },
                        Ok(_) => (bytes, info, Ok(Ok(cos))),
                        Err(e) => {
                            script_output.errors.push(format!("The form's scripts could not run: {e}"));
                            (bytes, info, Ok(Ok(cos)))
                        }
                    }
                }
                None => (bytes, info, Ok(Ok(cos))),
            },
            (_, cos) => (bytes, info, cos),
        };
        // The catalog leads to no page, but the reader found pages by scanning: gather the page
        // objects into a page tree as one more revision, or page edits address none of them
        // (#1656). Kept only when the reader then shows the same pages, and never on a signed
        // document, where writing the repair could rewrite the file under its signatures.
        let (bytes, info, cos) = match cos {
            Ok(Ok(cos)) if !info.pages.is_empty() && pdfcraft_organize::page_count(&cos).unwrap_or(0) == 0 => {
                let mut work = cos.clone();
                let signed = || pdfcraft_sign::pdf::list(&cos, &bytes, &context.trust).iter().any(|s| s.signed);
                let rebuilt = match pdfcraft_organize::recover_page_tree(&mut work) {
                    Ok(n) if n > 0 && !signed() => rebase(&work).ok().filter(|(_, i, _)| same_pages(&i.pages, &info.pages)),
                    _ => None,
                };
                match rebuilt {
                    Some((b, i, mut c)) => {
                        c.note_repair(format!("the page tree is missing; its {} pages were found by scanning the file", i.pages.len()));
                        (b, i, Ok(Ok(c)))
                    }
                    None => (bytes, info, Ok(Ok(cos))),
                }
            }
            cos => (bytes, info, cos),
        };
        // XFA notes survive the document being re-read after edits.
        let xfa_warnings: Vec<String> = if info.xfa.is_some() { info.warnings.clone() } else { Vec::new() };
        let as_opened = as_read.filter(|o| !Arc::ptr_eq(&o.bytes, &bytes));
        let mut document =
            Self::build_document(context, DocumentOpenData { name, path, bytes, info, structure: cos, render_password, password, xfa, as_opened });
        // A script that ran away on open turns the form's scripts off for this document.
        document.xfa_template = if ran_away { None } else { xfa_template };
        document.js_output.append(script_output);
        if ran_away {
            document.xfa_scripts_off = true;
            document.js_output.errors.push(XFA_SCRIPTS_OFF.into());
        }
        note_warnings(&mut document.xfa_warnings, &xfa_warnings);
        Ok(PreparedDocument { document })
    }

    /// Build a document record; `commit_open` later registers the prepared document in the session.
    fn build_document(context: &OpenContext, data: DocumentOpenData<'_>) -> Document {
        let DocumentOpenData { name, path, bytes, mut info, structure: cos, render_password, password, xfa, as_opened } = data;
        let mut config = RenderConfig { password: render_password.as_deref().map(Arc::from), ..Default::default() };
        let (mut editor, read_only_reason) = match cos {
            Ok(Ok(cos)) => {
                let keys = Keys { render: render_password.clone(), reopen: password.map(str::to_owned) };
                let saved = cos.bytes().clone();
                (
                    Some(Editor {
                        cos,
                        saved,
                        saved_keys: keys.clone(),
                        unsaved_file: false,
                        undo: Vec::new(),
                        redo: Vec::new(),
                        keys,
                        appearances: AppearanceCache::default(),
                        field_appearances: pdfcraft_forms::FieldAppearanceCache::default(),
                        text_blocks: TextBlocksCache::default(),
                        as_opened,
                    }),
                    None,
                )
            }
            Ok(Err(e)) => (None, Some(e.to_string())),
            Err(_) => (None, Some("the document structure could not be read for editing".into())),
        };
        let sig_cache = Arc::new(pdfcraft_sign::DigestCache::default());
        let mut signatures = editor.as_ref().map(|e| editor_signatures(e, &bytes, &context.trust, &sig_cache)).unwrap_or_default();
        // Only a signed file needs keeping as it was read.
        if !signatures.iter().any(|s| s.signed)
            && let Some(e) = editor.as_mut()
        {
            e.as_opened = None;
        }
        // The inspection reads only `/Info`; a file stating its title or author only in XMP still
        // shows them (#2373).
        if let Some(e) = &editor {
            for (field, value) in info_fields(&mut info, &e.cos) {
                if field.is_none() {
                    *field = value;
                }
            }
        }
        // The print preview draws the layers as they print.
        config.print_layers = print_preview_layers(editor.as_ref().map(|e| &e.cos), &info.layers);
        let display = display_bytes(editor.as_mut(), &bytes, &mut signatures, &context.captions);
        let renderer = RenderPool::new(display.clone(), render_threads(), display_config(&config));
        let (form, adopted) = editor
            .as_ref()
            .map(|e| {
                let mut fields = pdfcraft_forms::fields_with_adopted(&e.cos);
                xfa::mark_script_buttons(&e.cos, &mut fields.items);
                (fields.items, fields.adopted_page_fields)
            })
            .unwrap_or_default();
        // Fields the file lists only as page widgets are adopted leniently; the file says so.
        if adopted > 0
            && let Some(e) = &mut editor
        {
            let line = if adopted == 1 {
                "the form's /Fields list omits 1 field; it was read from the page annotations".to_string()
            } else {
                format!("the form's /Fields list omits {adopted} fields; they were read from the page annotations")
            };
            e.cos.note_repair(line);
        }
        Document {
            id: DocId(0),
            name,
            path,
            bytes,
            display,
            info,
            renderer,
            password: render_password,
            dirty: false,
            generation: 0,
            content_generation: 0,
            read_only_reason,
            form: Arc::new(form),
            marker_scan: OnceLock::new(),
            links: OnceLock::new(),
            signatures: Arc::new(signatures),
            trust: context.trust.clone(),
            captions: context.captions.clone(),
            sig_cache,
            editor,
            config,
            js_output: Default::default(),
            js_runtime: Default::default(),
            js_zoom: 100.0,
            js_page: 0,
            live: Default::default(),
            xfa,
            xfa_template: None,
            xfa_scripts_off: false,
            xfa_exited: Default::default(),
            xfa_ran_away: Default::default(),
            fonts_stale: false,
            xfa_warnings: Vec::new(),
            edit_notices: Vec::new(),
            alpha: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page file whose trailer has `trailer` added (`/Encrypt` given as object 5, `encrypt`).
    fn encrypted(encrypt: &str) -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>",
            "<< /Length 0 >>\nstream\n\nendstream",
            encrypt,
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        let id = "<00112233445566778899aabbccddeeff>";
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R /Encrypt 5 0 R /ID [{id} {id}] >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes(),
        );
        out
    }

    /// A password-protected file whose `startxref` is broken: the renderer's parser can't read it
    /// at all, the document model rebuilds it and finds it needs the password. It asks for the
    /// password, and with it the file opens.
    #[test]
    fn a_damaged_file_that_needs_a_password_asks_for_it() {
        // `/Encrypt` naming null reads as no encryption.
        let mut doc = pdfcraft_cos::Document::open(Arc::new(encrypted("null"))).expect("opens");
        let params = pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "u",
            owner_password: "o",
            permissions: -4,
            encrypt_metadata: true,
            seed: [7; 32],
        };
        doc.set_encryption(&params).expect("protects");
        let mut bytes = pdfcraft_cos::write_full(&doc, &SaveOptions::default()).expect("writes");
        let at = bytes.windows(9).rposition(|w| w == b"startxref").expect("a startxref");
        bytes.truncate(at);
        bytes.extend_from_slice(b"startxref\n99999\n%%EOF\n");
        let bytes = Arc::new(bytes);
        let asked = Session::new().open("locked.pdf", None, bytes.clone(), None);
        assert!(matches!(asked, Err(OpenError::NeedsPassword)), "{:?}", asked.err().map(|e| e.to_string()));
        assert!(Session::new().open("locked.pdf", None, bytes, Some("u")).is_ok(), "the password opens it");
    }

    /// Encryption for certificate recipients is named as the document model names it, not as the
    /// renderer's parser does (`UnsupportedAlgorithm`).
    #[test]
    fn certificate_encryption_is_named_when_it_cant_be_opened() {
        let bytes = encrypted("<< /Filter /Adobe.PubSec /SubFilter /adbe.pkcs7.s5 /V 4 /R 4 /Length 128 /Recipients [<3082>] >>");
        let Err(e) = Session::new().open("pubsec.pdf", None, Arc::new(bytes), None) else { panic!("a /Adobe.PubSec file opened") };
        let message = e.to_string();
        assert!(message.contains("/Adobe.PubSec"), "{message}");
        assert!(!message.contains("UnsupportedAlgorithm"), "{message}");
    }

    /// A file the renderer can't read that the document model found needs a password asks for the
    /// password: once it is given, the file may well read.
    #[test]
    fn the_models_security_verdict_wins_over_an_unreadable_file() {
        use pdfcraft_cos::CosError;
        let invalid = || OpenError::Invalid("no readable page tree or cross-reference data was found".into());
        let verdict = |cos: Result<pdfcraft_cos::Document, CosError>| security_verdict(invalid(), &Ok(cos));
        assert!(matches!(verdict(Err(CosError::NeedsPassword)), OpenError::NeedsPassword));
        assert!(matches!(verdict(Err(CosError::WrongPassword)), OpenError::WrongPassword));
        assert!(matches!(verdict(Err(CosError::Security("x".into()))), OpenError::Unsupported(m) if m.ends_with(": x")));
        // Anything else, the file read or not, stays the renderer's verdict.
        assert!(matches!(verdict(Err(CosError::NotPdf)), OpenError::Invalid(_)));
        assert!(matches!(verdict(Ok(pdfcraft_cos::Document::new_empty())), OpenError::Invalid(_)));
        assert!(matches!(security_verdict(OpenError::WrongPassword, &Ok(Err(CosError::NeedsPassword))), OpenError::WrongPassword));
    }

    /// A file whose `/Encrypt` is damaged opens, but no save writes it: without the `/Encrypt` its
    /// encrypted data could never be read again.
    #[test]
    fn a_file_whose_encryption_cant_be_read_is_not_saved() {
        let bytes = encrypted("E< /Filter /Standard /V 4 /R 4 /Length 128 /P -4 /O <00> /U <00> >>");
        let mut s = Session::new();
        let id = s.open("damaged.pdf", None, Arc::new(bytes.clone()), None).expect("opens");
        let refused = |r: Result<Arc<Vec<u8>>, crate::EditError>| r.is_err_and(|e| e.to_string().contains("/Encrypt"));
        assert!(refused(s.save_full_bytes(id)), "Save As wrote it");
        // Unedited, Save keeps the file's own bytes; an edit, written to be shown, is refused so.
        assert!(s.save_bytes(id).is_ok_and(|b| b.as_slice() == bytes.as_slice()));
        let edit = s.apply(id, crate::Edit::SetInfo { key: "Title".into(), value: "edited".into() });
        assert!(edit.is_err_and(|e| e.to_string().contains("/Encrypt")), "an edit was written");
        assert!(s.save_bytes(id).is_ok_and(|b| b.as_slice() == bytes.as_slice()));
    }
}
