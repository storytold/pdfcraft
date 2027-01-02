//! File > Save a copy for web viewing: a copy of the open document laid out so a viewer can show
//! its first page before the whole file has arrived (a linearized file, ISO 32000 Annex F).
//!
//! The native save panel has no place for an option, so this is a command of its own, shaped
//! like Reduce File Size: ask where the copy goes, then write it. The open document keeps its
//! own file and its unsaved state; a later Save in place rewrites the file in the ordinary
//! layout, which drops the web layout.

use std::path::{Path, PathBuf};

use craft::host::{PickRequest, WriteIntent};

use crate::PdfCraftApp;
use crate::create_ui::stem;

/// The picker's remembered-folder key for these copies.
const PURPOSE: &str = "document.save-web-copy";

impl PdfCraftApp {
    /// Ask where to put a copy of the active document laid out for web viewing, and write it
    /// there. A document the engine can't rewrite (signed, or open read-only) never gets here:
    /// the command is disabled with its reason.
    pub(crate) fn save_linearized_copy(&mut self) {
        let Some((_, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let name = format!("{} (web).pdf", stem(&doc.name));
        let folder = doc.path.as_deref().and_then(|p| Path::new(p).parent()).map(Path::to_path_buf);
        self.ask_where_to_save_web_copy(id, name, folder);
    }

    /// Ask for the copy's place and write it, asking again until it is written or the question is
    /// cancelled. A refused place never costs the user the copy, and no file is touched before the
    /// bytes are complete: the host replaces a file whole or not at all.
    fn ask_where_to_save_web_copy(&mut self, id: pdfcraft_engine::DocId, name: String, folder: Option<PathBuf>) {
        let mut request = PickRequest::save(PURPOSE).file_name(name.clone()).filter("PDF", &["pdf"]);
        if let Some(folder) = &folder {
            request = request.default_directory(folder.clone());
        }
        // With the target, a document closed, switched from or edited meanwhile gets no copy.
        let target = self.pick_target(Some(id));
        self.pick_file(request, target, move |app, ctx, picked| {
            let Some(path) = picked.paths().into_iter().next() else { return };
            // The open file under another spelling (a symlink, `..`, another case) is still the
            // open file; `same_file` resolves the chosen path when it is told what it resolves to.
            let resolved = std::fs::canonicalize(&path).ok();
            let path = path.to_string_lossy().into_owned();
            let open_file = |open: &str| craft::platform::open::same_file(Path::new(open), Path::new(&path), resolved.as_deref());
            if app.session.get(id).and_then(|d| d.path.as_deref()).is_some_and(open_file) {
                app.notify_tr("That is the open document's own file. Choose another name for the copy");
                return app.ask_where_to_save_web_copy(id, name, folder);
            }
            let Some((_, bytes)) = app.linearized_bytes(ctx, id) else { return };
            match app.host.files().write(Path::new(&path), &bytes, WriteIntent::SaveAs) {
                Ok(to_page) => app.web_copy_written(id, &path, to_page),
                Err(e) => {
                    app.notify_fmt("Couldn't write {path}: {e}", &[("path", &path), ("e", &e.to_string())]);
                    app.ask_where_to_save_web_copy(id, name, folder);
                }
            }
        });
    }
}

impl PdfCraftApp {
    /// After the copy is written to `path`: a tab opened from an attachment gives the copy its
    /// zone, as Save As does, and the notice says where the bytes went. A page that took them
    /// says so itself.
    fn web_copy_written(&mut self, id: pdfcraft_engine::DocId, path: &str, to_page: bool) {
        if to_page {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.mark_written_from(id, Path::new(path));
        #[cfg(target_arch = "wasm32")]
        let _ = id;
        let says = [("path", path)];
        if cfg!(target_arch = "wasm32") {
            self.notify_fmt("Downloaded {path} for web viewing. Editing and saving that file in place later drops the web layout", &says);
        } else {
            self.notify_fmt("Saved {path} for web viewing. Editing and saving that file in place later drops the web layout", &says);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use craft::host::{Picked, ScriptedFiles};
    use pdfcraft_engine::Edit;

    use super::super::tests::{answer_save, one_page_pdf, shown_on, shown_with_picks};

    /// A file that declares its own length in a linearization dictionary at its start.
    fn is_linearized(bytes: &[u8]) -> bool {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).into_owned();
        let Some(at) = head.find("/Linearized") else { return false };
        let rest = &head[at..];
        let Some(l) = rest.find("/L ") else { return false };
        let digits: String = rest[l + 3..].trim_start().chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<usize>().ok() == Some(bytes.len())
    }

    /// A one-page document with a Fill & Sign text mark.
    fn typewriter_pdf() -> Vec<u8> {
        pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Annots [4 0 R] >>")
            .obj("<< /Type /Annot /Subtype /FreeText /IT /FreeTextTypeWriter /Rect [20 20 120 40] /Contents (hi) /DA (/Helv 10 Tf 0 g) >>")
            .build()
    }

    /// A one-page document with a signed signature field.
    fn signed_pdf() -> Vec<u8> {
        pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Annots [4 0 R] >>")
            .obj("<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig) /V 5 0 R /Rect [20 20 180 60] /P 3 0 R >>")
            .obj("<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 1 2 1] /Contents <00> >>")
            .build()
    }

    #[test]
    fn the_command_writes_a_linearized_copy_and_leaves_the_open_file_alone() {
        let out = PathBuf::from("/docs/notes (web).pdf");
        let (mut h, files, _jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "notes.pdf", Some("/docs/notes.pdf".into()), one_page_pdf()).unwrap();
        assert!(h.state_mut().execute(&ctx, "file.save_linearized"));
        h.run_steps(2);
        assert_eq!(files.requests().len(), 1, "the question is out");
        assert!(files.file(&out).is_none(), "nothing is written before the answer");
        files.answer(Picked::Paths(vec![out.clone()]));
        h.run_steps(3);
        let copy = files.file(&out).expect("the copy is written where the user chose");
        assert!(is_linearized(&copy), "the copy declares its own length");
        assert_eq!(files.written(), vec![out], "only the copy is written");
        let (_, id) = h.state().active_ids().unwrap();
        assert_eq!(h.state().session.get(id).unwrap().path.as_deref(), Some("/docs/notes.pdf"), "the open document keeps its file");
    }

    #[test]
    fn an_ordinary_save_as_is_not_linearized() {
        let out = PathBuf::from("/docs/plain.pdf");
        let (mut h, files, jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "notes.pdf", Some("/docs/notes.pdf".into()), one_page_pdf()).unwrap();
        assert!(h.state_mut().apply_edit(&ctx, Edit::RotatePages { pages: vec![0], degrees: 90 }));
        h.state_mut().execute(&ctx, "file.save_as");
        h.run_steps(2);
        answer_save(&mut h, &files, &jobs, &out);
        let saved = files.file(&out).expect("Save As wrote the file");
        assert!(!is_linearized(&saved), "an ordinary save keeps the ordinary layout");
    }

    #[test]
    fn the_open_documents_own_file_is_refused_with_a_notice_and_another_place_is_asked() {
        use egui_kittest::kittest::Queryable;
        let own = PathBuf::from("/docs/notes.pdf");
        let (mut h, files, _jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "notes.pdf", Some("/docs/notes.pdf".into()), one_page_pdf()).unwrap();
        h.state_mut().execute(&ctx, "file.save_linearized");
        h.run_steps(2);
        files.answer(Picked::Paths(vec![own.clone()]));
        h.run_steps(3);
        assert!(files.written().is_empty(), "the open file is not replaced");
        assert_eq!(files.requests().len(), 2, "another place is asked for");
        assert!(h.query_by_label_contains("open document's own file").is_some(), "the refusal is said on screen");
    }

    #[test]
    fn the_open_file_under_another_spelling_is_refused_too() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let own = dir.path().join("notes.pdf");
        std::fs::write(&own, one_page_pdf()).unwrap();
        let alias = dir.path().join("sub").join("..").join("notes.pdf");
        let (mut h, files, _jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "notes.pdf", Some(own.to_string_lossy().into_owned()), one_page_pdf()).unwrap();
        h.state_mut().execute(&ctx, "file.save_linearized");
        h.run_steps(2);
        files.answer(Picked::Paths(vec![alias]));
        h.run_steps(3);
        assert!(files.written().is_empty(), "the open file is not replaced through an alias");
        assert_eq!(files.requests().len(), 2, "another place is asked for");
    }

    #[test]
    fn flattening_on_save_does_not_change_the_open_document_for_a_copy() {
        let out = PathBuf::from("/docs/notes (web).pdf");
        let (mut h, files, _jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().flatten_fill_sign_on_save = true;
        h.state_mut().open_bytes(&ctx, "marked.pdf", Some("/docs/marked.pdf".into()), typewriter_pdf()).unwrap();
        let (_, id) = h.state().active_ids().unwrap();
        let generation = h.state().session.get(id).unwrap().edit_generation();
        h.state_mut().execute(&ctx, "file.save_linearized");
        h.run_steps(2);
        files.answer(Picked::Paths(vec![out.clone()]));
        h.run_steps(3);
        assert!(files.file(&out).is_some_and(|b| is_linearized(&b)), "the copy is written");
        assert_eq!(h.state().session.get(id).unwrap().edit_generation(), generation, "the open document was not edited");
        assert_eq!(h.state().first_dirty(), None, "and has nothing unsaved");
    }

    #[test]
    fn the_copy_leaves_unsaved_edits_unsaved() {
        let out = PathBuf::from("/docs/notes (web).pdf");
        let (mut h, files, _jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "notes.pdf", Some("/docs/notes.pdf".into()), one_page_pdf()).unwrap();
        assert!(h.state_mut().apply_edit(&ctx, Edit::RotatePages { pages: vec![0], degrees: 90 }));
        h.state_mut().execute(&ctx, "file.save_linearized");
        h.run_steps(2);
        files.answer(Picked::Paths(vec![out.clone()]));
        h.run_steps(3);
        assert!(files.file(&out).is_some_and(|b| is_linearized(&b)), "the copy is written");
        assert_eq!(h.state().first_dirty(), Some(0), "the open document still has unsaved changes");
    }

    #[test]
    fn a_signed_document_is_refused_with_the_reason_and_nothing_is_asked_or_written() {
        let (mut h, files, _jobs) = shown_with_picks();
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "signed.pdf", Some("/docs/signed.pdf".into()), signed_pdf()).unwrap();
        let spec = pdfcraft_engine::commands::command("file.save_linearized").unwrap();
        let app = h.state_mut();
        assert!(!app.command_enabled(spec), "the command is disabled");
        let reason = app.disabled_reason(spec);
        assert!(reason.contains("digitally signed"), "the reason is readable: {reason}");
        app.posted_notices.clear();
        assert!(!app.execute(&ctx, "file.save_linearized"));
        let notices = format!("{:?}", app.posted_notices);
        h.run_steps(2);
        assert!(notices.contains("digitally signed"), "the refusal is said: {notices}");
        assert!(files.requests().is_empty(), "no question is asked");
        assert!(files.written().is_empty(), "nothing is written");
    }

    #[test]
    fn a_refused_write_keeps_the_old_file_and_asks_again() {
        let out = PathBuf::from("/docs/old (web).pdf");
        let files = Arc::new(ScriptedFiles::held().with_file(&out, b"previous copy".to_vec()).failing_writes(&out));
        let (mut h, _jobs) = shown_on(files.clone());
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "notes.pdf", Some("/docs/notes.pdf".into()), one_page_pdf()).unwrap();
        h.state_mut().execute(&ctx, "file.save_linearized");
        h.run_steps(2);
        files.answer(Picked::Paths(vec![out.clone()]));
        h.run_steps(3);
        assert_eq!(files.file(&out).as_deref(), Some(&b"previous copy"[..]), "the earlier file is intact");
        assert!(files.written().is_empty(), "nothing replaced it");
        assert_eq!(files.requests().len(), 2, "the user is asked for another place");
    }
}
