//! File ▸ Send by email… in the real shell (egui_kittest). The email app is never asked: a
//! stand-in takes the request and answers when the test says, and another stands in for the file
//! manager. Each fixture has an exclusive temporary root with automatic cleanup.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style, rect_quad};
use pdfcraft_platform::mail::{self, Answer, Compose, MailError, Why};
use pdfcraft_ui_egui::{LinkOrigin, PdfCraftApp, PendingLink};

/// Applies `e` to the active document, with the harness's context.
#[allow(dead_code)]
fn edit(h: &mut Harness<'static, PdfCraftApp>, e: pdfcraft_engine::Edit) -> bool {
    let ctx = h.ctx.clone();
    h.state_mut().apply_edit(&ctx, e)
}

/// The "couldn't attach" dialog is open.
#[allow(dead_code)]
fn problem_open(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.query_all_by_label("Couldn't attach the file").next().is_some()
}

/// The unapplied redactions question is open.
#[allow(dead_code)]
fn marks_open(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.query_all_by_label("Redactions aren't applied").next().is_some()
}

/// The text of every notice card shown, oldest first.
#[allow(dead_code)]
fn notices(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    craft::ui::runtime::toast::cards(&h.ctx, &craft::ui::runtime::env::WindowKey::main())
        .iter()
        .map(|card| {
            card.toast
                .title
                .iter()
                .chain(std::iter::once(&card.toast.message))
                .map(|t| t.as_str())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

const PDF: &[u8] = include_bytes!("../data/form.pdf");

#[derive(Default)]
struct TestFiles {
    roots: Vec<tempfile::TempDir>,
    copies: Vec<PathBuf>,
}
impl Drop for TestFiles {
    fn drop(&mut self) {
        for path in &self.copies {
            pdfcraft_platform::attachment::remove_copy(Some(path));
        }
    }
}
thread_local! {
    static FILES: RefCell<TestFiles> = RefCell::new(TestFiles::default());
    /// What the stand-in was asked to attach, and how to answer it.
    static SENT: RefCell<Vec<Compose>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<Option<Sender<Answer>>> = const { RefCell::new(None) };
    static REVEALED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// The `mailto:` addresses the email app was asked to open, and how to answer.
    static ADDRESSES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static ADDRESS_REPLY: RefCell<Option<Sender<Option<Why>>>> = const { RefCell::new(None) };
    static NO_HANDLER: RefCell<bool> = const { RefCell::new(false) };
}

fn address_stand_in(url: &str, _wake: Box<dyn FnOnce() + Send>) -> Result<Receiver<Option<Why>>, MailError> {
    if NO_HANDLER.with(|n| *n.borrow()) {
        return Err(MailError::Unsupported);
    }
    let (tx, rx) = channel();
    ADDRESSES.with(|a| a.borrow_mut().push(url.to_string()));
    ADDRESS_REPLY.with(|r| *r.borrow_mut() = Some(tx));
    Ok(rx)
}

/// Whether the last frame opened `url` as a web link (through the browser).
fn opened_as_web_link(h: &Harness<'static, PdfCraftApp>, url: &str) -> bool {
    h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(o) if o.url == url))
}

fn stand_in(compose: Compose, _wake: Box<dyn FnOnce() + Send>) -> Result<Receiver<Answer>, MailError> {
    let (tx, rx) = channel();
    FILES.with(|f| f.borrow_mut().copies.push(compose.path.clone()));
    SENT.with(|s| s.borrow_mut().push(compose));
    REPLY.with(|r| *r.borrow_mut() = Some(tx));
    Ok(rx)
}

fn reveal(path: &Path) -> Result<(), String> {
    REVEALED.with(|r| r.borrow_mut().push(path.to_path_buf()));
    Ok(())
}

fn answer(a: Answer) {
    REPLY.with(|r| r.borrow().as_ref().expect("a request was made").send(a).unwrap());
}

fn sent() -> Vec<Compose> {
    SENT.with(|s| s.borrow().clone())
}

/// A document opened from its own file, which this test writes.
fn harness(test: &str) -> (Harness<'static, PdfCraftApp>, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    FILES.with(|f| f.borrow_mut().roots.push(temp));
    let path = dir.join(format!("{test}.pdf"));
    std::fs::write(&path, PDF).unwrap();
    let p = path.to_string_lossy().into_owned();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::inline_app();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, &format!("{}.pdf", Path::new(&p).file_stem().unwrap().to_string_lossy()), Some(p.clone()), PDF.to_vec())
            .unwrap();
        app.send_email.sender = stand_in;
        app.send_email.reveal = reveal;
        app.send_email.open_address = address_stand_in;
        app
    });
    h.run_steps(4);
    (h, path)
}

/// The shortcut stays beside Export even before View more. Enter goes straight to
/// the same snapshot handoff as File and leaves the tools panel in place.
#[test]
fn send_email_from_the_tools_sidebar() {
    let (mut h, _) = harness("sidebar");
    h.set_option("mode", "all").unwrap();
    h.set_option("left", "open").unwrap();
    h.run_steps(3);
    let row = |s: &'static str| h.get_by(move |n| n.role() == egui::accesskit::Role::ListItem && n.label().is_some_and(|label| label.starts_with(s)));
    let export = row("Export a PDF").rect();
    let mail = row("Send by email…");
    assert!(mail.rect().top() >= export.bottom() - 1.0);
    assert!(mail.rect().bottom() <= row("Fill & Sign").rect().top() + 1.0);
    mail.focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(sent().len(), 1);
    assert_eq!(std::fs::read(&sent()[0].path).unwrap(), PDF);
    assert_eq!(h.state().left, pdfcraft_ui_egui::LeftPanel::AllTools);
}

#[test]
fn send_email_from_the_expanded_tools_search() {
    let (mut h, _) = harness("search");
    h.set_option("mode", "all").unwrap();
    h.set_option("left", "open").unwrap();
    h.run_steps(3);
    h.get_by_label("Expand all tools").click();
    h.run_steps(3);
    h.state_mut().all_tools_query = "email".into();
    h.run_steps(3);
    h.get_by(|n| n.role() == egui::accesskit::Role::ListItem && n.label().is_some_and(|s| s.starts_with("Send by email…"))).click();
    h.run_steps(3);
    assert!(!h.state().all_tools_full);
    assert_eq!(sent().len(), 1);
    assert_eq!(sent()[0].subject, "search");
}

/// The command is in the File menu; an unchanged file goes as it is; a default that can't take a
/// file brings the dialog, whose main button opens a message without it and shows the file.
#[test]
fn an_email_app_that_cant_take_the_file_gets_a_message_and_the_file_is_shown() {
    let (mut h, path) = harness("unchanged");
    crate::support::open_menu(&mut h, "File");
    // Pressed as a screen reader would: a pointer click on the File menu's lower items doesn't
    // reach them headless.
    crate::support::menu_row(&h, "Send by email…").click_accesskit();
    h.run_steps(2);

    let asked = sent();
    assert_eq!(asked.len(), 1);
    assert_ne!(asked[0].path, path, "a private snapshot even for an unchanged document");
    assert_eq!(std::fs::read(&asked[0].path).unwrap(), PDF);
    assert_eq!((asked[0].subject.as_str(), asked[0].to.len()), ("unchanged", 0));
    assert!(h.state().send_email.waiting());
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("Attaching unchanged.pdf to a new email message…"));

    // A second request while the first is under way asks nothing more.
    assert!(h.execute("file.send_email"));
    h.run_steps(1);
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("Still waiting for your email app…"));
    assert_eq!(sent().len(), 1);

    // The waiting notice is kept up while the first request is still waiting.
    h.run_steps(2);
    assert!(notices(&h).iter().any(|n| n == "Attaching unchanged.pdf to a new email message…"), "the waiting notice stays");

    // Still no answer: nothing changes.
    h.run_steps(2);
    assert!(h.state().send_email.waiting() && !crate::support::dialog_open(&h));

    answer(Answer::NotAttached { program: Some("Firefox".into()), why: Why::CantAttach, fallback: mail::fallback(&asked[0]) });
    h.run_steps(3);
    assert!(problem_open(&h));
    assert!(!h.state().send_email.waiting());
    assert!(!notices(&h).iter().any(|n| n.starts_with("Attaching")), "the waiting notice goes when the dialog comes");
    assert!(problem_open(&h));
    h.get_by_label_contains("Firefox can't take a file from PdfCraft.");
    h.get_by_label_contains("PdfCraft will show unchanged.pdf in its folder");
    close_button(&h);
    h.get_by_label(if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(windows) {
        "Reveal in File Explorer"
    } else {
        "Show in folder"
    });
    h.get_by_label("Open message and show file").click();
    h.run_steps(3);
    assert!(!crate::support::dialog_open(&h));
    assert_eq!(ADDRESSES.with(|a| a.borrow().clone()), ["mailto:?subject=unchanged"], "the email app opens it, not the browser");
    assert_eq!(REVEALED.with(|r| r.borrow().clone()), vec![asked[0].path.clone()]);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A clean document whose file was replaced on disk after it was opened (automatic reload off)
/// goes as what the person sees, a copy of the open version, never as the replacement.
#[test]
fn a_file_replaced_on_disk_is_not_what_goes() {
    let (mut h, path) = harness("replaced");
    let id = h.state().views[0].id;
    assert!(!h.state().session.get(id).unwrap().dirty);
    let replacement = [PDF, b"\n% replaced by another program\n".as_slice()].concat();
    std::fs::write(&path, &replacement).unwrap();
    assert!(h.execute("file.send_email"));
    h.run_steps(2);

    let asked = sent();
    assert_eq!(asked.len(), 1);
    let copy = &asked[0].path;
    assert_ne!(copy, &path, "not the file that changed");
    assert!(copy.starts_with(std::env::temp_dir()) && copy.ends_with("replaced.pdf"), "{}", copy.display());
    assert_eq!(std::fs::read(copy).unwrap(), PDF, "the open version, as it was loaded");
    assert_eq!(std::fs::read(&path).unwrap(), replacement, "the file on disk is left as it is");
    let _ = std::fs::remove_dir_all(copy.parent().unwrap());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Unsaved edits go as a copy under the temp folder; the open file and the document stay as they
/// were (nobody is asked to save). An opened message brings no dialog.
#[test]
fn unsaved_edits_go_as_a_copy_and_the_open_file_is_left_alone() {
    let (mut h, path) = harness("edited");
    edit(&mut h, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
    let id = h.state().views[0].id;
    assert!(h.state().session.get(id).unwrap().dirty);
    assert!(h.execute("file.send_email"));
    h.run_steps(2);

    let asked = sent();
    assert_eq!(asked.len(), 1);
    let copy = &asked[0].path;
    assert_ne!(copy, &path);
    assert!(copy.starts_with(std::env::temp_dir()) && copy.ends_with("edited.pdf"), "{}", copy.display());
    // The edits, saved after the original bytes (an incremental save; its date is the save's own).
    let written = std::fs::read(copy).unwrap();
    assert!(written.len() > PDF.len() && written.starts_with(PDF), "the copy is the document with its edits");
    assert!(written.windows(10).any(|w| w == b"/Rotate 90"), "the copy has the rotation");
    assert!(std::fs::read(&path).unwrap() == PDF, "the open file is unchanged");
    let doc = h.state().session.get(id).unwrap();
    assert!(doc.dirty && doc.path.as_deref() == Some(path.to_string_lossy().as_ref()), "the document is still the open file, with its edits unsaved");
    assert!(!crate::support::dialog_open(&h), "nobody is asked to save");

    answer(Answer::Opened { program: Some("Mail".into()) });
    h.run_steps(3);
    assert!(!h.state().send_email.waiting() && !crate::support::dialog_open(&h) && h.state().send_email.problem.is_none());
    // The copy's folder is its own, made for this send.
    let _ = std::fs::remove_dir_all(copy.parent().unwrap());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Unapplied redaction marks hide nothing in the file, so sending asks first: Cancel sends nothing,
/// Send anyway sends, and the next send asks again.
#[test]
fn unapplied_redaction_marks_ask_before_sending() {
    let (mut h, path) = harness("marks");
    let shape = Shape::Redact { quads: vec![rect_quad([80.0, 140.0, 100.0, 180.0])], overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    let mark = NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Test".into() };
    assert!(edit(&mut h, Edit::AddAnnotation(mark)));

    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    assert!(marks_open(&h));
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(!crate::support::dialog_open(&h) && sent().is_empty(), "Cancel sends nothing");

    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    h.get_by_label("Send anyway").click();
    h.run_steps(3);
    assert!(!crate::support::dialog_open(&h));
    assert_eq!(sent().len(), 1);
    answer(Answer::Opened { program: Some("Mail".into()) });
    h.run_steps(3);

    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    assert!(marks_open(&h), "each send asks");
    let _ = std::fs::remove_dir_all(sent()[0].path.parent().unwrap());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// The consent is for the document the question was asked about: if another one has become the
/// active document by the time "Send anyway" is pressed, nothing is sent.
#[test]
fn consent_to_send_marks_is_not_carried_to_another_document() {
    let (mut h, path) = harness("marks-other");
    let shape = Shape::Redact { quads: vec![rect_quad([80.0, 140.0, 100.0, 180.0])], overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    let mark = NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Test".into() };
    assert!(edit(&mut h, Edit::AddAnnotation(mark.clone())));
    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    assert!(marks_open(&h));

    {
        let ctx = h.ctx.clone();
        h.state_mut().open_bytes(&ctx, "other.pdf", None, PDF.to_vec())
    }
    .unwrap();
    assert!(edit(&mut h, Edit::AddAnnotation(mark)));
    h.run_steps(2);
    h.get_by_label("Send anyway").click();
    h.run_steps(3);
    assert!(sent().is_empty(), "the consent was for the first document");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A program that didn't answer, or no email app at all: the dialog says so, and Close closes it.
#[test]
fn every_failure_is_said_and_close_closes() {
    let (mut h, path) = harness("failures");
    for (why, text) in [
        (Why::NoProgram, "No email app is set up on this computer."),
        (Why::NoAnswer, "Your email app didn't open a message in time."),
        (Why::Failed("MAPI error 2".into()), "Your email app didn't open a message. It said: MAPI error 2."),
    ] {
        assert!(h.execute("file.send_email"));
        h.run_steps(2);
        let asked = sent().last().cloned().unwrap();
        answer(Answer::NotAttached { program: None, why, fallback: mail::fallback(&asked) });
        h.run_steps(3);
        assert!(problem_open(&h));
        h.get_by_label_contains(text);
        close_button(&h).click();
        h.run_steps(3);
        assert!(!crate::support::dialog_open(&h) && h.state().send_email.problem.is_none());
    }
    assert!(REVEALED.with(|r| r.borrow().is_empty()) && ADDRESSES.with(|a| a.borrow().is_empty()), "Close opens nothing");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A document with a typed-in field, on screen whole, opened from its own file.
fn form_harness(test: &str, pdf: &[u8]) -> (Harness<'static, PdfCraftApp>, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    FILES.with(|f| f.borrow_mut().roots.push(temp));
    let path = dir.join(format!("{test}.pdf"));
    std::fs::write(&path, pdf).unwrap();
    let (p, bytes) = (path.to_string_lossy().into_owned(), pdf.to_vec());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::inline_app();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, &format!("{}.pdf", Path::new(&p).file_stem().unwrap().to_string_lossy()), Some(p.clone()), bytes.clone())
            .unwrap();
        app.set_option(&cc.egui_ctx, "left", "closed").unwrap();
        app.set_option(&cc.egui_ctx, "zoom", "150").unwrap();
        app.send_email.sender = stand_in;
        app.send_email.reveal = reveal;
        app.send_email.open_address = address_stand_in;
        app
    });
    crate::support::settle(&mut h);
    (h, path)
}

fn click_field(h: &mut Harness<'static, PdfCraftApp>, name: &str) {
    let p = {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        let f = doc.form.iter().find(|f| f.name == name).unwrap();
        pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[0], &doc.info, f, 0).expect("on screen").center()
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
}

/// What is typed into a field and not yet entered goes with the document, as it does for Save.
#[test]
fn text_still_being_typed_into_a_field_is_in_the_attachment() {
    let (mut h, path) = form_harness("typing", PDF);
    click_field(&mut h, "name");
    assert!(h.state().views[0].session.forms.focus.is_some(), "the field's editor is open");
    h.event(egui::Event::Text("Ada Lovelace".into()));
    h.run_steps(2);

    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    let asked = sent();
    assert_eq!(asked.len(), 1);
    assert_ne!(asked[0].path, path, "a copy: the typing made the document differ from its file");
    assert!(std::fs::read(&asked[0].path).unwrap().windows(12).any(|w| w == b"Ada Lovelace"), "the typed text is in the copy");
    assert_eq!(std::fs::read(&path).unwrap(), PDF, "the open file is unchanged");
    answer(Answer::Opened { program: None });
    h.run_steps(3);
    let _ = std::fs::remove_dir_all(asked[0].path.parent().unwrap());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A value the field's script refuses stops the handoff and leaves the valid value unchanged.
#[test]
fn a_refused_field_value_sends_nothing() {
    let (mut h, path) = form_harness("refused", &validated_form());
    click_field(&mut h, "qty");
    h.event(egui::Event::Text("500".into()));
    h.run_steps(2);

    assert!(h.execute("file.send_email"));
    h.run_steps(3);
    assert!(sent().is_empty(), "the stand-in was never asked");
    assert!(!h.state().send_email.waiting());
    let shown = crate::support::shown_notice(&h);
    assert!(shown.as_deref().is_some_and(|text| text.contains("At most 100")), "the script's message is shown: {shown:?}");
    assert!(h.state().views[0].session.forms.focus.is_none(), "main drops a rejected validation value");
    let doc = h.state().session.get(h.state().views[0].id).unwrap();
    let field = doc.form.iter().find(|field| field.name == "qty").unwrap();
    assert_eq!(field.value, ["4"], "the field keeps its valid value");
    assert!(!doc.dirty && doc.can_undo().is_none(), "the rejected value creates no edit");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A field with a script that refuses a quantity over 100.
fn validated_form() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (qty) /V (4) /Rect [20 350 280 372] /P 3 0 R /F 4 /AA << /V << /S /JavaScript /JS (if (event.value > 100) { app.alert('At most 100'); event.rc = false; }) >> >> >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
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
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A failure that arrives while the "save changes?" question is open waits behind it (the
/// question is not a dialog, but nothing may cover it), and the "still waiting" notice stays up
/// meanwhile.
#[test]
fn an_answer_waits_behind_the_save_question_and_the_waiting_notice_stays() {
    let (mut h, path) = harness("save-question");
    edit(&mut h, Edit::RotatePages { pages: vec![0], degrees: 90 });
    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    assert!(h.state().send_email.waiting());
    let asked = sent();

    // Closing the edited document asks whether to save it.
    assert!(h.execute("file.close"));
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Save changes to").next().is_some(), "the save question is open");

    // A second request while waiting says so, and that notice is kept up, not left to fade.
    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("Still waiting for your email app…"));
    h.run_steps(2);
    assert!(notices(&h).iter().any(|n| n.starts_with("Attaching")), "the waiting notice is kept up, not left to fade");

    answer(Answer::NotAttached { program: None, why: Why::NoAnswer, fallback: mail::fallback(&asked[0]) });
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Save changes to").next().is_some(), "the question is still there");
    assert!(!problem_open(&h) && h.state().send_email.problem.is_none(), "the dialog waits");
    assert!(h.state().send_email.waiting());

    // Once the question is answered the dialog comes.
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(problem_open(&h));
    assert!(h.state().send_email.problem.is_some());
    let _ = std::fs::remove_dir_all(asked[0].path.parent().unwrap());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A copy made for the email app that was never handed to it (the request itself refused) is
/// removed; one the app was asked to attach stays.
#[test]
fn a_copy_that_was_never_handed_over_is_removed() {
    fn refuse(compose: Compose, _wake: Box<dyn FnOnce() + Send>) -> Result<Receiver<Answer>, MailError> {
        SENT.with(|s| s.borrow_mut().push(compose));
        Err(MailError::CouldNotStart("refused".into()))
    }
    let (mut h, path) = harness("refused-copy");
    edit(&mut h, Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.state_mut().send_email.sender = refuse;
    assert!(h.execute("file.send_email"));
    h.run_steps(2);
    let asked = sent();
    assert_eq!(asked.len(), 1);
    assert!(!asked[0].path.exists(), "the copy is gone");
    assert!(!asked[0].path.parent().unwrap().exists(), "and its folder");
    assert!(path.exists(), "the open file is never touched");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// #6552 review (ioman2): a document's email link, once allowed, opens in the email app through
/// the system's handler for `mailto:` links, not through the browser. Where the email app fails,
/// or there is no handler to ask, it opens as a web link after all; a web link is unchanged.
#[test]
fn an_allowed_email_link_opens_in_the_email_app_and_falls_back_to_a_web_link() {
    let (mut h, path) = harness("email_link");
    let url = "mailto:ap@example.org?subject=Invoice";
    let allow = |h: &mut Harness<'static, PdfCraftApp>, url: &str| {
        h.state_mut().pending_link = Some(PendingLink { url: url.into(), origin: LinkOrigin::Link });
        h.state_mut().resolve_pending_link(true);
    };
    allow(&mut h, url);
    h.step();
    assert_eq!(ADDRESSES.with(|a| a.borrow().clone()), [url]);
    assert!(!opened_as_web_link(&h, url), "the browser isn't asked");
    ADDRESS_REPLY.with(|r| r.borrow().as_ref().unwrap().send(None).unwrap());
    h.step();
    assert!(!opened_as_web_link(&h, url), "it opened: nothing more");
    // The email app couldn't open it: a web link after all.
    allow(&mut h, url);
    ADDRESS_REPLY.with(|r| r.borrow().as_ref().unwrap().send(Some(Why::Failed("no".into()))).unwrap());
    h.step();
    assert!(opened_as_web_link(&h, url), "a failure opens it as a web link");
    // No handler to ask on this system: a web link straight away.
    NO_HANDLER.with(|n| *n.borrow_mut() = true);
    allow(&mut h, url);
    h.step();
    assert!(opened_as_web_link(&h, url));
    assert_eq!(ADDRESSES.with(|a| a.borrow().len()), 2);
    NO_HANDLER.with(|n| *n.borrow_mut() = false);
    // A web address never goes to the email app.
    allow(&mut h, "https://example.org/");
    h.step();
    assert!(opened_as_web_link(&h, "https://example.org/"));
    assert_eq!(ADDRESSES.with(|a| a.borrow().len()), 2);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// The dialog's Close button: on Linux the in-window File menu holds a hidden "Close" of its own.
fn close_button<'a>(h: &'a Harness<'static, PdfCraftApp>) -> egui_kittest::Node<'a> {
    h.get_by(|n| n.role() == egui::accesskit::Role::Button && !n.is_hidden() && n.label().as_deref() == Some("Close"))
}

#[test]
fn overlapping_email_links_keep_each_requests_fallback() {
    let (mut h, _path) = harness("overlapping-links");
    let first = "mailto:first@example.org";
    let second = "mailto:second@example.org";
    let allow = |h: &mut Harness<'static, PdfCraftApp>, url: &str| {
        h.state_mut().pending_link = Some(PendingLink { url: url.into(), origin: LinkOrigin::Link });
        h.state_mut().resolve_pending_link(true);
    };
    allow(&mut h, first);
    let reply1 = ADDRESS_REPLY.with(|r| r.borrow().as_ref().unwrap().clone());
    allow(&mut h, second);
    let reply2 = ADDRESS_REPLY.with(|r| r.borrow().as_ref().unwrap().clone());
    reply1.send(Some(Why::NoAnswer)).unwrap();
    reply2.send(Some(Why::NoAnswer)).unwrap();
    h.step();
    assert!(opened_as_web_link(&h, first) && opened_as_web_link(&h, second));
}
