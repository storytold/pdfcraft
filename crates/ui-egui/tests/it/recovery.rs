//! Autosave and crash recovery: a session is "crashed" by dropping the app without a clean
//! quit, and a new session must offer, recover or discard what was autosaved.

use crate::support;

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
use pdfcraft_ui_egui::{Dialog, FilePurpose, PdfCraftApp, RecoveryStore};

fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Confidential {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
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
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn store(tag: &str) -> RecoveryStore {
    let dir = std::env::temp_dir().join(format!("pdfcraft-recovery-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    RecoveryStore::new(dir)
}

/// Snapshot files (the PDF and its sidecar), not the running instances' lock files.
fn files_in(s: &RecoveryStore) -> usize {
    std::fs::read_dir(s.dir())
        .map(|d| d.flatten().filter(|e| e.path().extension().and_then(std::ffi::OsStr::to_str) != Some("lock")).count())
        .unwrap_or(0)
}

/// A session that edits a document, autosaves, and then "crashes" (is dropped).
fn crashed_session(s: &RecoveryStore, bytes: Vec<u8>, password: Option<&str>, path: Option<&str>) {
    let mut app = PdfCraftApp::new();
    app.set_option("language", "en").unwrap();
    app.enable_recovery(s.clone());
    match password {
        Some(pw) => {
            app.open_bytes("work.pdf", path.map(str::to_string), bytes).unwrap();
            app.submit_password(Some(pw.to_string()));
        }
        None => app.open_bytes("work.pdf", path.map(str::to_string), bytes).unwrap(),
    }
    assert!(app.apply_edit(Edit::DeletePages { pages: vec![0] }));
    app.autosave_now();
    // Dropped without a clean quit: the recovery entry stays.
}

fn harness(s: RecoveryStore) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app.enable_recovery(s);
        app
    });
    h.run_steps(4);
    h
}

#[test]
fn a_crashed_session_is_offered_and_recovered_unsaved() {
    let s = store("recover");
    crashed_session(&s, fixture(3), None, Some("/docs/work.pdf"));
    assert_eq!(s.list().len(), 1);
    let mut h = harness(s.clone());
    h.get_by_label("Recover unsaved documents?");
    h.get_by_label("work.pdf");
    h.get_by_label("Recover").click();
    support::wait_until(&mut h, "recovered document", |app| app.views.len() == 1);
    let app = h.state();
    assert_eq!(app.views.len(), 1);
    let doc = app.session.get(app.views[0].id).unwrap();
    assert!(doc.dirty, "recovered changes are unsaved");
    assert_eq!(doc.path.as_deref(), Some("/docs/work.pdf"), "the original path is kept, as what Save offers (#3923)");
    assert_eq!(doc.info.pages.len(), 2, "the edit survived the crash");
    assert_eq!(s.list().len(), 1, "the entry stays until the document is saved or closed");
}

#[test]
fn discarding_removes_the_autosaves() {
    let s = store("discard");
    crashed_session(&s, fixture(2), None, None);
    let mut h = harness(s.clone());
    h.get_by_label("Discard").click();
    h.run_steps(3);
    assert!(h.state().views.is_empty());
    assert_eq!(files_in(&s), 0);
}

#[test]
fn saving_or_closing_clears_the_entry_and_nothing_is_written_for_clean_documents() {
    let s = store("save");
    let mut app = PdfCraftApp::new();
    app.set_option("language", "en").unwrap();
    app.enable_recovery(s.clone());
    app.open_bytes("a.pdf", None, fixture(2)).unwrap();
    app.autosave_now();
    assert_eq!(files_in(&s), 0, "no changes, no autosave");
    app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 });
    app.autosave_now();
    assert_eq!(s.list().len(), 1);
    let out = std::env::temp_dir().join(format!("pdfcraft-recovery-saved-{}.pdf", std::process::id()));
    app.save_override = Some(out.to_string_lossy().into_owned());
    assert!(app.save_active(pdfcraft_ui_egui::SaveTarget::InPlace));
    assert_eq!(files_in(&s), 0, "saved: nothing to recover");
    // Edit again, autosave, then close and discard.
    app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 });
    app.autosave_now();
    assert_eq!(s.list().len(), 1);
    app.close_tab(0);
    assert_eq!(files_in(&s), 0, "closed: nothing to recover");
    let _ = std::fs::remove_file(out);
}

/// Whether any recovery snapshot in `s` holds `text`, in its bytes or in a decoded stream.
fn snapshot_holds(s: &RecoveryStore, text: &[u8]) -> bool {
    let found = |data: &[u8]| data.windows(text.len()).any(|w| w == text);
    s.list().iter().filter_map(|m| s.read(&m.key).ok()).any(|bytes| {
        found(&bytes)
            || pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).is_ok_and(|doc| {
                doc.scan_objects().any(|(_, o)| matches!(&*o, pdfcraft_cos::Object::Stream(st) if st.decoded().is_ok_and(|d| found(&d))))
            })
    })
}

/// Applying redactions replaces the recovery snapshot at once: the one autosaved before still holds
/// what the marks covered, until the next autosave, and for good after a crash.
#[test]
fn applying_redactions_replaces_the_recovery_snapshot_at_once() {
    let s = store("redact");
    let mut h = harness(s.clone());
    h.state_mut().open_bytes("a.pdf", None, fixture(1)).unwrap();
    assert!(h.state_mut().apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
    h.state_mut().autosave_now();
    assert!(snapshot_holds(&s, b"Confidential"), "the autosave before the redaction holds the page's text");
    // Redact pages: the current page, then apply.
    assert!(h.state_mut().execute("redact.mark"));
    h.run_steps(2);
    h.state_mut().execute("redact.pages");
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    h.state_mut().dialog = Some(Dialog::RedactApply);
    h.run_steps(2);
    h.get_by_label("Apply").click();
    h.run_steps(4);
    assert!(!snapshot_holds(&s, b"Confidential"), "a recovery snapshot still holds the redacted text");
    assert_eq!(s.list().len(), 1, "the redacted document is autosaved in its place");
    s.clear();
}

/// An autosave that could not be written leaves the document due, so the next one writes it.
/// Renewing the snapshot after a redaction removes the old one first, so nothing else is left.
#[test]
fn a_failed_autosave_is_written_by_the_next_one() {
    let s = store("retry");
    // A file where the folder belongs: the folder can't be made, so nothing can be written.
    std::fs::write(s.dir(), b"").unwrap();
    let mut app = PdfCraftApp::new();
    app.set_option("language", "en").unwrap();
    app.enable_recovery(s.clone());
    app.open_bytes("a.pdf", None, fixture(1)).unwrap();
    assert!(app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
    app.autosave_now();
    assert!(s.list().is_empty(), "the folder can't be made");
    std::fs::remove_file(s.dir()).unwrap();
    app.autosave_now();
    assert_eq!(s.list().len(), 1, "the snapshot that failed is written by the next autosave");
    s.clear();
}

#[test]
fn quitting_cleanly_leaves_nothing_behind() {
    let s = store("quit");
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe({
        let s = s.clone();
        move |_cc| {
            let mut app = PdfCraftApp::new();
            app.set_option("language", "en").unwrap();
            app.enable_recovery(s);
            app.open_bytes("q.pdf", None, fixture(2)).unwrap();
            app
        }
    });
    h.run_steps(3);
    h.state_mut().apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.state_mut().autosave_now();
    assert_eq!(s.list().len(), 1);
    // Quit → "Don't save" → the app closes and the autosave is removed.
    h.state_mut().close_request = Some(pdfcraft_ui_egui::CloseRequest::Quit);
    h.run_steps(2);
    h.get_by_label("Don't save").click();
    h.run_steps(4);
    assert!(h.state().views.is_empty());
    h.state_mut().shutdown_recovery();
    assert_eq!(files_in(&s), 0);
}

/// `bytes` protected with an open password (AES-256).
fn encrypted(bytes: Vec<u8>, password: &str) -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: password,
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: true,
        seed: [2; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

/// Check that an encrypted document is autosaved without plaintext and recovered only after the password is
/// entered.
#[test]
fn encrypted_documents_are_autosaved_encrypted_and_recovered_with_the_password() {
    let bytes = encrypted(fixture(2), "pw");
    let s = store("encrypted");
    crashed_session(&s, bytes, Some("pw"), None);
    let meta = s.list().remove(0);
    assert!(meta.encrypted);
    let saved = s.read(&meta.key).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("Confidential"), "no plaintext on disk");
    let mut h = harness(s.clone());
    h.get_by_label_contains("password-protected");
    h.get_by_label("Recover").click();
    support::wait_until(&mut h, "recovery password prompt", |app| app.password_prompt.is_some());
    // The prompt is laid out in the pass after the one that set it.
    for _ in 0..10 {
        if h.query_by_role(Role::PasswordInput).is_some() {
            break;
        }
        h.run_steps(1);
    }
    let field = h.get_by_role(Role::PasswordInput);
    field.focus();
    field.type_text("pw");
    h.run_steps(2);
    h.key_press(Key::Enter);
    support::wait_until(&mut h, "unlocked recovery", |app| app.views.len() == 1);
    let app = h.state();
    assert_eq!(app.views.len(), 1);
    let d = app.session.get(app.views[0].id).unwrap();
    assert!(d.dirty);
    assert_eq!(d.info.pages.len(), 1);
    let _ = Modifiers::NONE;
}

/// Content of a PDF opened or unlocked with a non-empty password isn't encrypted once it leaves
/// that document: Extract pages (also from such an extract or after the permissions password),
/// Summarize comments, Combine, an attachment opened in its own tab, pages pasted elsewhere after
/// their tab closed, comments pasted into another document. None of these is autosaved. From an unprotected PDF, each is. An edited plain document in the same
/// store is autosaved every time, so an empty store can't pass for an exclusion.
#[test]
fn content_of_a_protected_pdf_is_not_autosaved_in_plain_text() {
    let mut leaks = Vec::new();
    for protected in [true, false] {
        for how in ["extract", "summary", "combine", "re-extract", "unlock", "attachment", "paste", "comments"] {
            let tag = format!("{how}-{protected}");
            let s = store(&format!("made-{tag}"));
            let mut app = PdfCraftApp::new();
            app.set_option("language", "en").unwrap();
            app.enable_recovery(s.clone());
            // No open password; the permissions password is entered once it is open.
            let by_owner = matches!(how, "unlock" | "paste");
            let open_password = if by_owner { "" } else { "pw" };
            let source = if protected { encrypted(fixture(2), open_password) } else { fixture(2) };
            if how == "combine" {
                app.use_files(FilePurpose::Combine, vec![("secret.pdf".into(), source), ("plain.pdf".into(), fixture(1))]);
                if protected {
                    assert!(app.combine_unlock_rows(&[0], "pw"), "{tag}");
                }
                app.combine_staged();
            } else {
                app.open_bytes("secret.pdf", None, source).unwrap();
                if protected && !by_owner {
                    app.submit_password(Some("pw".into()));
                }
                let id = app.views[0].id;
                if by_owner {
                    app.session.unlock(id, "owner").unwrap();
                }
                match how {
                    "summary" => {
                        let shape = Shape::Note { at: [100.0, 100.0], icon: NoteIcon::Comment };
                        let style = Style::default_for(&shape);
                        let note = NewAnnotation { page: 0, shape, style, contents: "Secret note".into(), author: String::new() };
                        assert!(app.apply_edit(Edit::AddAnnotation(note)), "{tag}");
                        app.summarize_comments();
                    }
                    "attachment" => {
                        assert!(app.apply_edit(Edit::AddAttachment { name: "inner.pdf".into(), bytes: fixture(1), description: None, mime: None }));
                        app.attachment_action(id, 0, true);
                        assert!(app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }), "{tag}");
                    }
                    "paste" => {
                        app.copy_pages(false);
                        app.close_tab(0);
                        app.open_bytes("plain.pdf", None, fixture(1)).unwrap();
                        app.paste_pages();
                    }
                    "comments" => {
                        let shape = Shape::Note { at: [100.0, 100.0], icon: NoteIcon::Comment };
                        let style = Style::default_for(&shape);
                        let note = NewAnnotation { page: 0, shape, style, contents: "Secret note".into(), author: String::new() };
                        assert!(app.apply_edit(Edit::AddAnnotation(note)), "{tag}");
                        app.views[0].comments.select_only((0, 0));
                        assert!(app.copy_selected_comments(0), "{tag}");
                        app.open_bytes("plain.pdf", None, fixture(1)).unwrap();
                        assert!(app.paste_comments(1, None, Some((0, [100.0, 100.0]))), "{tag}");
                    }
                    _ => app.extract_selection(),
                }
                if how == "re-extract" {
                    app.extract_selection();
                    assert_eq!(app.views.len(), 3, "{tag}: the second extract opened");
                }
            }
            let (name, dirty) = app.views.last().and_then(|v| app.session.get(v.id)).map(|d| (d.name.clone(), d.dirty)).unwrap_or_default();
            assert!(dirty && name != "secret.pdf", "{tag}: the document holding the content is open and unsaved ({name})");
            app.open_bytes("control.pdf", None, fixture(1)).unwrap();
            assert!(app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }), "{tag}");
            app.autosave_now();
            let snapshots = s.list();
            assert!(snapshots.iter().any(|m| m.name == "control.pdf"), "{tag}: the control document has no snapshot");
            if protected {
                leaks.extend(snapshots.iter().filter(|m| !m.encrypted && m.name != "control.pdf").map(|m| format!("{tag}: {}", m.name)));
            } else {
                assert!(snapshots.iter().any(|m| m.name == name), "{tag}: {name} has no snapshot");
            }
            s.clear();
        }
    }
    assert!(leaks.is_empty(), "autosaved in plain text: {leaks:?}");
}

/// Open `secret.pdf` (protected: with its open password) in a session autosaving into `s`.
fn harness_with_source(s: &RecoveryStore, protected: bool) -> Harness<'static, PdfCraftApp> {
    let mut h = harness(s.clone());
    let source = if protected { encrypted(fixture(1), "pw") } else { fixture(1) };
    h.state_mut().open_bytes("secret.pdf", None, source).unwrap();
    if protected {
        h.state_mut().submit_password(Some("pw".into()));
    }
    support::wait_until(&mut h, "secret.pdf open", |app| app.views.len() == 1);
    h.state_mut().system_clipboard = false;
    support::settle(&mut h);
    h
}

/// Whether `name` was autosaved in plain text after an autosave now.
fn autosaved_plain(h: &mut Harness<'static, PdfCraftApp>, s: &RecoveryStore, name: &str) -> bool {
    h.state_mut().autosave_now();
    s.list().iter().any(|m| m.name == name && !m.encrypted)
}

/// Text copied in Edit a PDF from a PDF opened with its password and pasted into another document:
/// that document is not autosaved. From an unprotected PDF, it is.
#[test]
fn objects_pasted_from_a_protected_pdf_are_not_autosaved_in_plain_text() {
    for protected in [true, false] {
        let s = store(&format!("objects-{protected}"));
        let mut h = harness_with_source(&s, protected);
        assert!(h.state_mut().execute("edit.edit_text"));
        h.run_steps(4);
        for key in [Key::A, Key::C] {
            h.key_press_modifiers(Modifiers::COMMAND, key);
            h.run_steps(4);
        }
        assert!(h.state().object_clipboard.is_some(), "{protected}: the objects are copied");
        h.state_mut().open_bytes("plain.pdf", None, fixture(1)).unwrap();
        h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::EditText;
        support::settle(&mut h);
        h.key_press_modifiers(Modifiers::COMMAND, Key::V);
        h.run_steps(4);
        let app = h.state();
        assert!(app.session.get(app.views[1].id).is_some_and(|d| d.dirty), "{protected}: the objects are pasted into plain.pdf");
        assert_eq!(autosaved_plain(&mut h, &s, "plain.pdf"), !protected, "{protected}: {:?}", s.list());
        s.clear();
    }
}

/// Add a note to tab `i`'s first page, active from now on, and copy it.
fn copy_note(h: &mut Harness<'static, PdfCraftApp>, i: usize) {
    let app = h.state_mut();
    app.active = Some(i);
    let shape = Shape::Note { at: [100.0, 100.0], icon: NoteIcon::Comment };
    let style = Style::default_for(&shape);
    let note = NewAnnotation { page: 0, shape, style, contents: format!("Note {i}"), author: String::new() };
    assert!(app.apply_edit(Edit::AddAnnotation(note)));
    app.views[i].comments.select_only((0, 0));
    assert!(app.copy_selected_comments(i));
}

/// Click the middle of tab `i`'s first page, where comments hanging on the pointer are placed.
fn click_first_page(h: &mut Harness<'static, PdfCraftApp>, i: usize) {
    let p = h.state().views[i].page_screen_rect(0).unwrap().center();
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Comments copied from a PDF opened with its password and hanging on the pointer in another
/// document keep their protection when other comments are copied before a click places them: the
/// document they land in is not autosaved. From an unprotected PDF, it is.
#[test]
fn comments_placed_from_a_protected_pdf_after_another_copy_are_not_autosaved() {
    for protected in [true, false] {
        let s = store(&format!("placed-{protected}"));
        let mut h = harness_with_source(&s, protected);
        for name in ["plain.pdf", "other.pdf"] {
            h.state_mut().open_bytes(name, None, fixture(1)).unwrap();
        }
        copy_note(&mut h, 0);
        h.state_mut().active = Some(1);
        assert!(h.state_mut().paste_comments(1, None, None), "{protected}: the comments hang on the pointer");
        // Another document's comments are copied before the click.
        copy_note(&mut h, 2);
        h.state_mut().active = Some(1);
        support::settle(&mut h);
        click_first_page(&mut h, 1);
        let app = h.state();
        assert_eq!(app.session.get(app.views[1].id).map(|d| d.info.annotations.len()), Some(1), "{protected}: the comment is placed");
        assert_eq!(autosaved_plain(&mut h, &s, "plain.pdf"), !protected, "{protected}: {:?}", s.list());
        assert!(s.list().iter().any(|m| m.name == "other.pdf"), "{protected}: the other document is autosaved");
        s.clear();
    }
}

/// Comments copied from a PDF opened with its password can come back from the system clipboard
/// with other line endings and a trailing line break: the document a click places them in is still
/// not autosaved. From an unprotected PDF, it is.
#[test]
fn comments_pasted_back_with_other_line_endings_are_not_autosaved() {
    for protected in [true, false] {
        let s = store(&format!("line-endings-{protected}"));
        let mut h = harness_with_source(&s, protected);
        h.state_mut().open_bytes("plain.pdf", None, fixture(1)).unwrap();
        copy_note(&mut h, 0);
        let text = h.state().comment_clipboard.as_ref().map(|c| c.xfdf.replace('\n', "\r\n") + "\r\n").unwrap_or_default();
        h.state_mut().active = Some(1);
        support::settle(&mut h);
        h.event(egui::Event::Paste(text));
        h.run_steps(3);
        click_first_page(&mut h, 1);
        let app = h.state();
        assert_eq!(app.session.get(app.views[1].id).map(|d| d.info.annotations.len()), Some(1), "{protected}: the comment is placed");
        assert_eq!(autosaved_plain(&mut h, &s, "plain.pdf"), !protected, "{protected}: {:?}", s.list());
        s.clear();
    }
}

/// Paste comments from a menu of a tab that isn't the active one (the old file's half of a
/// side-by-side comparison) pastes into that tab's document, the one the menu was allowed for, and
/// keeps it out of autosave when they come from a PDF opened with its password. From an unprotected
/// PDF, it is autosaved.
#[test]
fn comments_pasted_from_the_menu_of_another_tab_are_not_autosaved() {
    for protected in [true, false] {
        let s = store(&format!("menu-{protected}"));
        let mut h = harness_with_source(&s, protected);
        for name in ["plain.pdf", "other.pdf"] {
            h.state_mut().open_bytes(name, None, fixture(1)).unwrap();
        }
        copy_note(&mut h, 0);
        let app = h.state_mut();
        app.active = Some(2);
        assert!(app.paste_comments(1, None, Some((0, [100.0, 100.0]))), "{protected}");
        app.autosave_now();
        let plain: Vec<String> = s.list().into_iter().filter(|m| !m.encrypted).map(|m| m.name).collect();
        s.clear();
        assert!(!plain.iter().any(|n| n == "other.pdf"), "{protected}: other.pdf took the paste and is autosaved in plain text: {plain:?}");
        assert_eq!(plain.iter().any(|n| n == "plain.pdf"), !protected, "{protected}: {plain:?}");
        let app = h.state();
        assert_eq!(app.session.get(app.views[1].id).map(|d| d.info.annotations.len()), Some(1), "{protected}: pasted where the menu was");
    }
}

/// Comments copied from a PDF opened with its password and pasted into another PDF opened with its
/// own: that one is still autosaved, encrypted. Into one that opens without a password (its
/// permissions password entered), it is not, as its snapshot would open without one too.
#[test]
fn comments_pasted_into_a_pdf_opened_with_its_password_are_autosaved_encrypted() {
    for open_password in ["pw2", ""] {
        let s = store(&format!("into-protected-{}", open_password.len()));
        let mut h = harness_with_source(&s, true);
        h.state_mut().open_bytes("dest.pdf", None, encrypted(fixture(2), open_password)).unwrap();
        let app = h.state_mut();
        if open_password.is_empty() {
            app.session.unlock(app.views[1].id, "owner").unwrap();
        } else {
            app.submit_password(Some(open_password.into()));
        }
        support::wait_until(&mut h, "dest.pdf open", |app| app.views.len() == 2);
        copy_note(&mut h, 0);
        let app = h.state_mut();
        app.active = Some(1);
        assert!(app.paste_comments(1, None, Some((0, [100.0, 100.0]))), "{open_password:?}");
        app.autosave_now();
        let snapshots: Vec<(String, bool)> = s.list().into_iter().map(|m| (m.name, m.encrypted)).collect();
        s.clear();
        assert!(snapshots.iter().all(|(_, encrypted)| *encrypted), "{open_password:?}: autosaved in plain text: {snapshots:?}");
        let dest = snapshots.iter().any(|(name, _)| name == "dest.pdf");
        assert_eq!(dest, !open_password.is_empty(), "{open_password:?}: dest.pdf autosaved: {snapshots:?}");
    }
}

/// #813: cancelling the password prompt of a recovered snapshot must not hand its path and
/// recovery entry to the next encrypted document that is unlocked (Save would then overwrite
/// the snapshot's original file and delete the snapshot).
#[test]
fn a_cancelled_recovery_password_does_not_attach_to_the_next_unlocked_document() {
    let s = store("cancelled");
    crashed_session(&s, encrypted(fixture(2), "pw-a"), Some("pw-a"), Some("/docs/A.pdf"));
    assert_eq!(s.list().len(), 1);
    let mut h = harness(s.clone());
    h.get_by_label("Recover").click();
    support::wait_until(&mut h, "recovery password prompt", |app| app.password_prompt.is_some());
    assert!(h.state().password_prompt.is_some(), "the snapshot asks for its password");
    // The new modal registers its layer before its controls become interactive.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.query_by_label("Cancel").is_none_or(|node| node.accesskit_node().is_disabled()) {
        h.step();
        assert!(std::time::Instant::now() < deadline, "the password Cancel button did not become enabled");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().password_prompt.is_none());
    assert!(h.state().views.is_empty());

    let app = h.state_mut();
    app.open_bytes("B.pdf", Some("/docs/B.pdf".into()), encrypted(fixture(1), "pw-b")).unwrap();
    app.submit_password(Some("pw-b".into()));
    support::wait_until(&mut h, "unlocked B", |app| app.views.len() == 1);
    let app = h.state();
    assert_eq!(app.views.len(), 1);
    let b = app.session.get(app.views[0].id).unwrap();
    assert_eq!(b.path.as_deref(), Some("/docs/B.pdf"), "B keeps its own path");
    assert!(!b.dirty, "B is clean: it is not the recovered document");
    assert_eq!(s.list().len(), 1, "A's snapshot is still in the store");
    assert_eq!(app.recoverable.len(), 1, "and on offer again");

    // Closing B (clean, so no prompt) must not remove A's snapshot either.
    h.state_mut().execute("file.close");
    h.run_steps(3);
    assert!(h.state().views.is_empty());
    assert_eq!(s.list().len(), 1, "A's snapshot survives closing B");
}

#[test]
fn incomplete_entries_are_preserved_until_explicitly_discarded() {
    let s = store("partial");
    std::fs::create_dir_all(s.dir()).unwrap();
    let bytes = fixture(1);
    std::fs::write(s.dir().join("orphan.pdf"), &bytes).unwrap();
    std::fs::write(s.dir().join("broken.json"), b"{ not json").unwrap();
    for _ in 0..2 {
        let entries = s.list();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, "orphan");
        assert_eq!(entries[0].path, None);
        assert_eq!(s.read("orphan").unwrap(), bytes);
        assert_eq!(files_in(&s), 2, "listing must not remove any recovery files");
    }
    s.clear();
    assert!(!s.dir().join("orphan.pdf").exists());
    assert_eq!(files_in(&s), 0, "metadata without a snapshot holds no work and is cleared too");
}

#[test]
fn a_failed_metadata_write_keeps_the_completed_snapshot_recoverable() {
    let s = store("metadata-write-failure");
    let meta = pdfcraft_ui_egui::RecoveryMeta {
        key: "snapshot".into(),
        name: "work.pdf".into(),
        path: Some("original.pdf".into()),
        saved_at: 1,
        encrypted: false,
        instance: None,
    };
    // A directory at the sidecar path makes its atomic rename fail after the PDF was written.
    std::fs::create_dir_all(s.dir().join("snapshot.json")).unwrap();
    let bytes = fixture(2);
    assert!(s.write(&meta, &bytes).is_err());
    assert_eq!(s.read("snapshot").unwrap(), bytes);
    let entries = s.list();
    assert_eq!(s.read("snapshot").unwrap(), bytes, "a failed sidecar write must not lose the PDF");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].key, "snapshot");
    assert_eq!(entries[0].path, None, "an unknown original path must require Save As");
}

#[test]
fn missing_corrupt_or_mismatched_metadata_recovers_the_snapshot_without_an_original_path() {
    for case in ["missing", "corrupt", "mismatched"] {
        let s = store(case);
        crashed_session(&s, fixture(3), None, Some("original.pdf"));
        let mut meta = s.list().remove(0);
        let saved = s.read(&meta.key).unwrap();
        let sidecar = s.dir().join(format!("{}.json", meta.key));
        match case {
            "missing" => std::fs::remove_file(&sidecar).unwrap(),
            "corrupt" => std::fs::write(&sidecar, b"{ not json").unwrap(),
            _ => {
                meta.key = "other-snapshot".into();
                std::fs::write(&sidecar, serde_json::to_vec(&meta).unwrap()).unwrap();
            }
        }
        let mut h = harness(s.clone());
        h.get_by_label("Recover").click();
        support::wait_until(&mut h, "recovery without valid metadata", |app| app.views.len() == 1);
        let app = h.state();
        assert_eq!(app.views.len(), 1, "{case}");
        let doc = app.session.get(app.views[0].id).unwrap();
        assert!(doc.dirty);
        assert_eq!(doc.path, None);
        assert_eq!(doc.info.pages.len(), 2, "the edit survived missing metadata: {case}");
        let recovered = s.list();
        assert_eq!(recovered.len(), 1);
        assert_eq!(s.read(&recovered[0].key).unwrap(), saved);
        // The damaged sidecar was replaced with metadata for the recovered snapshot.
        let sidecar: pdfcraft_ui_egui::RecoveryMeta = serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!((sidecar.key.as_str(), sidecar.path.as_deref()), (recovered[0].key.as_str(), None), "{case}");
    }
}

/// Check that an encrypted snapshot without metadata still asks for its password and is recovered without
/// rewriting its bytes.
#[test]
fn an_encrypted_snapshot_without_metadata_still_requires_its_password() {
    let s = store("encrypted-orphan");
    crashed_session(&s, encrypted(fixture(2), "pw"), Some("pw"), Some("original.pdf"));
    let meta = s.list().remove(0);
    let saved = s.read(&meta.key).unwrap();
    std::fs::remove_file(s.dir().join(format!("{}.json", meta.key))).unwrap();
    let mut h = harness(s.clone());
    h.get_by_label("Recover").click();
    support::wait_until(&mut h, "orphan recovery password prompt", |app| app.password_prompt.is_some());
    for _ in 0..10 {
        if h.query_by_role(Role::PasswordInput).is_some() {
            break;
        }
        h.run_steps(1);
    }
    assert!(h.state().views.is_empty());
    let field = h.get_by_role(Role::PasswordInput);
    field.focus();
    field.type_text("pw");
    h.run_steps(2);
    h.key_press(Key::Enter);
    support::wait_until(&mut h, "unlocked orphan recovery", |app| app.views.len() == 1);
    let app = h.state();
    assert_eq!(app.views.len(), 1);
    let doc = app.session.get(app.views[0].id).unwrap();
    assert!(doc.dirty);
    assert_eq!(doc.path, None);
    assert_eq!(doc.info.pages.len(), 1);
    assert_eq!(s.read(&meta.key).unwrap(), saved, "recovery must not rewrite encrypted bytes");
    let sidecar: pdfcraft_ui_egui::RecoveryMeta =
        serde_json::from_slice(&std::fs::read(s.dir().join(format!("{}.json", meta.key))).unwrap()).unwrap();
    assert!(sidecar.encrypted, "the replacement metadata records that the snapshot is encrypted");
}

/// Through the control channel, the reply to a click comes after the click's effects: state read
/// right after it already reflects them (found driving the live app).
#[test]
fn control_click_effects_are_visible_when_the_reply_arrives() {
    let s = store("control");
    crashed_session(&s, fixture(2), None, None);
    let slot: std::sync::Arc<std::sync::Mutex<Option<pdfcraft_ui_egui::control::ControlClient>>> = Default::default();
    let (slot2, s2) = (slot.clone(), s.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        *slot2.lock().unwrap() = Some(app.attach_control(&cc.egui_ctx));
        app.enable_recovery(s2);
        app
    });
    h.run_steps(4);
    let c = slot.lock().unwrap().take().unwrap();
    let call = |h: &mut Harness<'static, PdfCraftApp>, m: &str, p: serde_json::Value| {
        let rx = c.send(m, p);
        for _ in 0..30 {
            h.step();
            if let Ok(r) = rx.try_recv() {
                return r.unwrap();
            }
        }
        panic!("no reply to {m}");
    };
    assert_eq!(call(&mut h, "ui.state", serde_json::json!({}))["dialog"], "Recovery");
    call(&mut h, "ui.click", serde_json::json!({ "label": "Discard" }));
    assert_eq!(files_in(&s), 0, "discarded by the time the click is answered");
    assert_eq!(call(&mut h, "ui.state", serde_json::json!({}))["dialog"], serde_json::Value::Null);
}

/// A running instance's autosaves are its own (#2166): a second instance started meanwhile
/// does not offer them, so it cannot discard them either; once the first is gone, they are
/// offered. A sidecar naming a lock file outside the folder is a plain leftover. Each instance
/// is a store of its own here: a clone shares its instance.
#[test]
fn a_running_instances_autosaves_are_not_offered_to_a_second_instance() {
    let s = store("live");
    let instance = || RecoveryStore::new(s.dir());
    let mut first = PdfCraftApp::new();
    first.set_option("language", "en").unwrap();
    first.enable_recovery(instance());
    first.open_bytes("work.pdf", None, fixture(2)).unwrap();
    assert!(first.apply_edit(Edit::DeletePages { pages: vec![0] }));
    first.autosave_now();
    assert_eq!(files_in(&s), 2);
    let second = harness(instance());
    assert!(second.state().recoverable.is_empty() && second.state().dialog.is_none(), "the first instance is still running");
    drop(second);
    drop(first);
    let third = harness(instance());
    assert_eq!(third.state().recoverable.len(), 1, "offered once the first instance is gone");
    assert_eq!(files_in(&s), 2, "listing removes no snapshot");
    drop(third);
    let meta =
        std::fs::read_dir(s.dir()).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().and_then(|x| x.to_str()) == Some("json")).unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&meta).unwrap()).unwrap();
    json["instance"] = "../../outside.lock".into();
    std::fs::write(&meta, json.to_string()).unwrap();
    let fourth = harness(instance());
    assert_eq!(fourth.state().recoverable.len(), 1, "a name outside the folder is not looked at, and the snapshot is offered");
}

/// Snapshots are unsaved copies of open documents, so on Unix only the owner may open the
/// folder: a new one is made that way, and one an earlier version left with the default mode is
/// tightened when an instance starts.
#[cfg(unix)]
#[test]
fn the_recovery_folder_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |s: &RecoveryStore| std::fs::metadata(s.dir()).unwrap().permissions().mode() & 0o777;
    let fresh = store("owner-only");
    crashed_session(&fresh, fixture(2), None, None);
    assert_eq!(files_in(&fresh), 2);
    assert_eq!(mode(&fresh), 0o700);

    let earlier = store("owner-only-earlier");
    std::fs::create_dir_all(earlier.dir()).unwrap();
    std::fs::set_permissions(earlier.dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
    earlier.claim();
    assert_eq!(mode(&earlier), 0o700);
}
