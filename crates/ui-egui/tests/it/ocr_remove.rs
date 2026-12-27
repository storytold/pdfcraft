//! Scan & OCR ▸ Remove recognized text… in the real shell (egui_kittest) on synthetic scans: the
//! dialog counts what can and cannot go, Remove takes the layer off the chosen pages, a page that
//! cannot be cleared is named with the reason, Undo puts the text back, and a document that
//! forbids changes is refused.

use craft::pages::ui::PageRangeOptions;
use craft::pages::{PageRange, PageScope};
use craft::ui::patterns::form_dialogs::HostedParamDialog;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

use crate::support::AppHarness as _;

/// What one page of the fixture holds: a layer marked as this app marks it, another program's
/// layer, nothing, or invisible text drawn together with text that shows (it cannot come off).
#[derive(Clone, Copy)]
enum Kind {
    Marked,
    Other,
    Plain,
    Mixed,
}

fn scans_pdf(kinds: &[Kind]) -> Vec<u8> {
    let picture = "q 200 0 0 100 0 0 cm /Im1 Do Q\n";
    let n = kinds.len();
    let contents: Vec<String> = kinds
        .iter()
        .map(|k| match k {
            Kind::Marked => format!("{picture}/OCR BMC BT /F1 12 Tf 3 Tr 20 20 Td (marked words) Tj ET EMC\n"),
            Kind::Other => format!("{picture}BT /F1 12 Tf 3 Tr 20 20 Td (other words) Tj ET\n"),
            Kind::Plain => picture.to_string(),
            Kind::Mixed => format!("{picture}BT /F1 12 Tf 3 Tr 20 20 Td (hidden) Tj 0 Tr (shown) Tj ET\n"),
        })
        .collect();
    let first_content = 3 + n + 2;
    let kids: String = (0..n).map(|k| format!("{} 0 R ", 3 + k)).collect();
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into(), format!("<< /Type /Pages /Kids [{kids}] /Count {n} >>")];
    for k in 0..n {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {} 0 R /Resources << /Font << /F1 {} 0 R >> /XObject << /Im1 {} 0 R >> >> >>",
            first_content + k,
            3 + n,
            4 + n
        ));
    }
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    objs.push(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n0\nendstream".into(),
    );
    for c in &contents {
        objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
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

fn harness(bytes: Vec<u8>, setup: impl Fn(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scans.pdf", None, bytes.clone()).unwrap();
            setup(&mut app);
            app
        }
    });
    h.run_steps(4);
    h
}

fn report(h: &Harness<'_, PdfCraftApp>) -> pdfcraft_engine::ocr::remove::RemoveReport {
    let id = h.state().views[0].id;
    h.state().session.check_recognized_text(id, &[]).unwrap()
}

fn set_range(h: &mut Harness<'_, PdfCraftApp>, range: PageRange) {
    let ctx = h.ctx.clone();
    let id = craft::ui::dialog::dialog_id("ocr.remove_text");
    let value = serde_json::to_value(PageRangeOptions::field_value(&range)).unwrap();
    h.state_mut().dialogs.set_json_field(&ctx, id, "range", value).unwrap();
    h.run_steps(2);
}

fn press_remove(h: &mut Harness<'_, PdfCraftApp>) -> bool {
    let ctx = h.ctx.clone();
    let pressed = h.state_mut().dialogs.confirm::<HostedParamDialog>(&ctx);
    h.run_steps(3);
    pressed
}

const FOUR: [Kind; 4] = [Kind::Marked, Kind::Other, Kind::Plain, Kind::Mixed];

#[test]
fn the_dialog_counts_then_removes_names_the_page_it_could_not_clear_and_undo_puts_it_back() {
    let mut h = harness(scans_pdf(&FOUR), |_| {});
    let id = h.state().views[0].id;
    assert_eq!((report(&h).removed(), report(&h).refused_pages()), (2, vec![3]));
    assert!(h.execute("ocr.remove_text"));
    h.run_steps(2);
    h.get_by_label_contains("2 pages have recognized text you can remove.");
    h.get_by_label_contains("Page 4 cannot be cleared");
    h.get_by_label_contains("Undo (Ctrl+Z) puts it back");
    assert!(press_remove(&mut h), "Remove was enabled");
    let notices = crate::support::shown_notices(&h).join("\n");
    assert!(notices.contains("Removed the recognized text from 2 pages. Press Ctrl+Z to put them back."), "{notices}");
    assert!(notices.contains("Page 4 was left as it was") && notices.contains("cannot be cleared"), "the refused page is named: {notices}");
    let after = report(&h);
    assert_eq!((after.removed(), after.refused_pages()), (0, vec![3]));
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Remove recognized text"));
    h.undo();
    h.run_steps(2);
    assert_eq!(report(&h).removed(), 2, "Undo puts the recognized text back");
}

#[test]
fn only_the_chosen_pages_are_cleared() {
    let mut h = harness(scans_pdf(&FOUR), |_| {});
    assert!(h.execute("ocr.remove_text"));
    h.run_steps(2);
    set_range(&mut h, PageRange { scope: PageScope::Range, from: 2, to: Some(2), ..PageRange::default() });
    h.get_by_label_contains("1 page has recognized text you can remove.");
    assert!(h.query_by_label_contains("cannot be cleared").is_none(), "page 4 is not chosen");
    assert!(press_remove(&mut h));
    let notices = crate::support::shown_notices(&h).join("\n");
    assert!(notices.contains("Removed the recognized text from 1 page. Press Ctrl+Z to put it back."), "{notices}");
    let after = report(&h);
    assert_eq!((after.removed(), after.refused_pages()), (1, vec![3]), "page 1 was not chosen");
}

#[test]
fn remove_is_off_when_nothing_can_go() {
    for (kinds, said) in
        [(vec![Kind::Plain], "None of these pages has recognized text that can be removed."), (vec![Kind::Mixed], "Page 1 cannot be cleared")]
    {
        let mut h = harness(scans_pdf(&kinds), |_| {});
        assert!(h.execute("ocr.remove_text"));
        h.run_steps(2);
        h.get_by_label_contains(said);
        assert!(!press_remove(&mut h), "Remove is off: {said}");
        assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_undo(), None);
    }
}

#[test]
fn a_document_that_forbids_changes_is_refused_with_a_message_and_no_dialog() {
    let mut h = harness(scans_pdf(&FOUR), |app| {
        app.apply_edit(
            &egui::Context::default(),
            pdfcraft_engine::Edit::Protect(pdfcraft_engine::Protection {
                permissions_password: Some("owner".into()),
                changes: pdfcraft_engine::Changes::None,
                ..Default::default()
            }),
        );
        let bytes = app.session.save_bytes(app.views[0].id).unwrap();
        app.open_bytes(&egui::Context::default(), "locked.pdf", None, bytes.as_ref().clone()).unwrap();
    });
    // Whether the command is offered or run past its enablement, nothing opens and nothing changes.
    let ran = h.execute("ocr.remove_text");
    h.run_steps(2);
    assert!(h.state().dialogs.is_empty(), "no dialog opens (ran: {ran})");
    let id = h.state().views[h.state().active.unwrap()].id;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "a refused command leaves nothing to undo");
    assert!(
        crate::support::shown_notices(&h).iter().any(|n| n.contains("The document's security settings don't allow this change")),
        "{:?}",
        crate::support::shown_notices(&h)
    );
}

#[test]
fn confirming_removes_from_the_document_the_dialog_was_opened_on_even_after_a_tab_switch() {
    let mut h = harness(scans_pdf(&FOUR), |app| {
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "other.pdf", None, scans_pdf(&[Kind::Marked])).unwrap();
        app.active = Some(0);
    });
    let (first, second) = (h.state().views[0].id, h.state().views[1].id);
    assert!(h.execute("ocr.remove_text"));
    h.run_steps(2);
    assert!(h.execute("view.next_tab"));
    h.run_steps(2);
    assert_eq!(h.state().active, Some(1), "the other tab is active under the open dialog");
    assert!(press_remove(&mut h));
    let session = &h.state().session;
    assert_eq!(session.check_recognized_text(first, &[]).unwrap().removed(), 0, "the document the dialog counted was cleared");
    assert_eq!(session.check_recognized_text(second, &[]).unwrap().removed(), 1, "the document now showing was not touched");
    assert_eq!(session.get(second).unwrap().can_undo(), None);
}

#[test]
fn the_undo_the_notice_names_acts_on_the_document_that_was_cleared() {
    let mut h = harness(scans_pdf(&FOUR), |app| {
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "other.pdf", None, scans_pdf(&[Kind::Marked])).unwrap();
        app.active = Some(0);
    });
    let (first, second) = (h.state().views[0].id, h.state().views[1].id);
    assert!(h.execute("ocr.remove_text"));
    h.run_steps(2);
    assert!(h.execute("view.next_tab"));
    h.run_steps(2);
    assert_eq!(h.state().active, Some(1), "the other tab is active under the open dialog");
    assert!(press_remove(&mut h));
    let active = h.state().active.map(|i| h.state().views[i].id);
    assert_eq!(active, Some(first), "the tab Ctrl+Z acts on is the cleared document, not the other one");
    assert!(h.state().session.get(first).unwrap().can_undo().is_some());
    assert_eq!(h.state().session.get(second).unwrap().can_undo(), None);
}

#[test]
fn the_count_follows_the_document_when_its_text_changes_under_the_open_dialog() {
    let mut h = harness(scans_pdf(&[Kind::Marked, Kind::Marked]), |_| {});
    let id = h.state().views[0].id;
    let ctx = h.ctx.clone();
    let (_, edit) = h.state().session.plan_remove_recognized_text(id, &[0, 1]).unwrap();
    assert!(h.state_mut().apply_edit(&ctx, edit.unwrap()));
    h.run_steps(2);
    assert!(h.execute("ocr.remove_text"));
    h.run_steps(2);
    h.get_by_label_contains("None of these pages has recognized text that can be removed.");
    // The text comes back (as a recognition finishing under the dialog would bring it).
    h.undo();
    h.run_steps(4);
    h.get_by_label_contains("2 pages have recognized text you can remove.");
    assert!(press_remove(&mut h), "Remove is on once there is text to remove");
    assert_eq!(report(&h).removed(), 0);
}

#[test]
fn the_count_follows_the_document_when_it_is_saved_under_the_open_dialog() {
    let mut h = harness(scans_pdf(&[Kind::Marked, Kind::Marked]), |_| {});
    let id = h.state().views[0].id;
    assert!(h.execute("ocr.remove_text"));
    h.run_steps(2);
    h.get_by_label_contains("2 pages have recognized text you can remove.");
    let saved = h.state().session.save_full_bytes(id).unwrap();
    h.state_mut().session.mark_saved(id, saved, None).unwrap();
    h.run_steps(4);
    h.get_by_label_contains("2 pages have recognized text you can remove.");
    assert!(press_remove(&mut h), "Remove is on after the save");
    assert_eq!(report(&h).removed(), 0, "nothing is left to remove");
    assert!(h.state().session.get(id).unwrap().can_undo().is_some(), "the removal is an undo step");
}
